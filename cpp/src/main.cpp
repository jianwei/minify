#include "cache.hpp"
#include "protocol.hpp"
#include "static_service.hpp"
#include <charconv>
#include <chrono>
#include <csignal>
#include <iostream>
#include <sstream>

namespace minify {
namespace {
using httplib::Request;
using httplib::Response;

void remove_hop_headers(httplib::Headers &headers) {
    std::vector<std::string> drop;
    auto [start, end] = headers.equal_range("Connection");
    for (auto it = start; it != end; ++it) {
        std::istringstream list(it->second);
        std::string field;
        while (std::getline(list, field, ',')) {
            auto begin = field.find_first_not_of(" \t");
            if (begin != field.npos)
                drop.push_back(field.substr(begin, field.find_last_not_of(" \t") - begin + 1));
        }
    }
    for (const auto &field : drop)
        headers.erase(field);
    for (auto name : {"Connection", "Keep-Alive", "Proxy-Authenticate", "Proxy-Authorization",
                      "Proxy-Connection", "TE", "Trailer", "Transfer-Encoding", "Upgrade"})
        headers.erase(name);
}

void forward(const Config &cfg, const Request &request, Response &response) {
    response = Response{};
    if (!cfg.compat_origin.empty()) {
        httplib::Client php(cfg.compat_origin);
        php.set_connection_timeout(5);
        php.set_read_timeout(30);
        php.set_write_timeout(30);
        constexpr auto timeout = std::chrono::seconds(30);
        php.set_max_timeout(timeout);
        php.set_path_encode(false);
        php.set_decompress(false);
        Request upstream;
        upstream.method = request.method;
        upstream.path = request.target;
        upstream.body = request.body;
        upstream.headers = request.headers;
        remove_hop_headers(upstream.headers);
        upstream.headers.erase("Content-Length");
        const auto deadline = std::chrono::steady_clock::now() + timeout;
        auto reply = php.send(upstream);
        if (reply) {
            response.status = reply->status;
            response.headers = std::move(reply->headers);
            remove_hop_headers(response.headers);
            response.body = std::move(reply->body);
            if (request.method != "HEAD")
                response.headers.erase("Content-Length");
            return;
        }
        if (std::chrono::steady_clock::now() >= deadline ||
            reply.error() == httplib::Error::ConnectionTimeout) {
            response.status = 504;
            return;
        }
    }
    response.status = 502;
    response.set_content("PHP 回退服务不可用", "text/plain; charset=utf-8");
}

void builder(const Config &cfg, const Request &request, Response &response, std::string_view path) {
    if (path == "/min/builder") {
        response.set_redirect("/min/builder/" + request.target.substr(path.size()), 301);
        return;
    }
    auto name = path.substr(std::string_view("/min/builder/").size());
    bool asset = name == "bm.js" || name == "bm2.js" || name == "_index.js" ||
                 name == "jquery-1.12.4.min.js" || name == "rewriteTest.js";
    if (!asset && !name.empty() && name != "index.php" && name != "test.php" && name != "ocCheck.php") {
        response.status = 404;
        return;
    }
    if (cfg.enable_builder || cfg.compat_only || (asset && !cfg.compat_origin.empty()))
        throw ResolveError::Compat;
    if (asset) {
        auto file = cfg.doc_root / "min/builder" / name;
        if (fs::is_regular_file(fs::symlink_status(file)))
            response.set_content(read_file(file), "application/javascript");
        else
            response.status = 404;
    } else if (name == "ocCheck.php")
        protocol::redirect(response, "/");
    else if (name == "test.php")
        response.set_content("", "text/html; charset=utf-8");
    else
        response.set_content("This application is not enabled. See "
                             "https://github.com/mrclay/minify/blob/master/docs/BuilderApp.wiki.md",
                             "text/plain; charset=utf-8");
}

class Service {
    Config config;
    Cache cache;
    void serve(const Request &request, Response &response) {
        auto raw = std::string_view(request.target);
        auto path = raw.substr(0, raw.find('?'));
        if (path == "/min/builder" || path.starts_with("/min/builder/"))
            return builder(config, request, response, path);
        auto params = query(raw);
        bool is_static = path == "/min/static" || path.starts_with("/min/static/");
        if (!params && !is_static) {
            response.status = 404;
            return;
        }
        if (config.compat_only && !is_static)
            throw ResolveError::Compat;
        auto cfg = config.snapshot();
        if (is_static) {
            return serve_static(cfg, request, response, [&](Selection &selection) {
                auto inputs = prepare(cfg, selection);
                for (size_t i = 0; i < inputs.size(); ++i)
                    if (!inputs[i])
                        inputs[i] = read_snapshot(selection.sources[i].path);
                Config defaults;
                defaults.doc_root = cfg.doc_root;
                defaults.symlinks = cfg.symlinks;
                return combine(defaults, selection, inputs, false);
            });
        }
        auto selection = resolve(cfg, *params);
        // 样式依赖的时间同样决定 304，须先于条件请求判断。
        auto inputs = prepare(cfg, selection);
        auto debug = protocol::debug(cfg, request, *params);
        if (protocol::conditional(cfg, request, response, *params, selection.mtime, debug))
            return;
        auto compressed = !protocol::encoding(cfg, request).empty();
        auto body = cache.generate(cfg, selection, inputs, debug, compressed);
        protocol::respond(cfg, request, response, *params, selection.kind, selection.mtime, debug,
                          std::move(body));
    }

  public:
    explicit Service(Config config) : config(std::move(config)), cache(this->config) {}
    void operator()(const Request &request, Response &response) {
        try {
            serve(request, response);
        } catch (ResolveError error) {
            switch (error) {
            case ResolveError::Redirect:
                return protocol::redirect(response, config.enable_builder ? "builder/" : "/");
            case ResolveError::Empty:
                return protocol::no_sources(response);
            case ResolveError::BadRequest:
                return protocol::error(response, 400);
            case ResolveError::Compat:
                return forward(config, request, response);
            }
        } catch (const Unsupported &) {
            forward(config, request, response);
        } catch (const std::exception &error) {
            std::cerr << "资源生成失败，" << error.what() << '\n';
            protocol::error(response, 503);
        }
    }
};

std::pair<std::string, int> listen_address(const std::string &value) {
    auto delimiter = value.rfind(':');
    if (delimiter == value.npos || !delimiter)
        throw std::invalid_argument("缺少监听地址");
    std::string host = value.substr(0, delimiter);
    if (host.starts_with('[') && host.ends_with(']'))
        host = host.substr(1, host.size() - 2);
    int port = 0;
    auto end = value.data() + value.size();
    auto [p, ec] = std::from_chars(value.data() + delimiter + 1, end, port);
    if (ec != std::errc{} || p != end || port < 1 || port > 65535 || host.empty())
        throw std::invalid_argument("监听地址无效");
    return {host, port};
}

int run() {
    auto config = Config::load();
    auto [host, port] = listen_address(config.listen);
    httplib::Server server;
    server.new_task_queue = [threads = config.workers] { return new httplib::ThreadPool(threads); };
    server.set_keep_alive_max_count(1000);
    Service service(config);
    httplib::Server::Handler handler = std::ref(service);
    server.Get("/.*", handler);
    server.Post("/.*", handler);
    server.Put("/.*", handler);
    server.Patch("/.*", handler);
    server.Delete("/.*", handler);
    server.Options("/.*", handler);
    server.set_post_routing_handler([](const Request &request, Response &response) {
        // cpp-httplib 会在业务层之后补写长度，HEAD 保留对应 GET 的长度。
        if (response.status == 304 || response.status == 204)
            response.headers.erase("Content-Length");
        else if (response.get_header_value_count("Content-Length") > 1) {
            response.headers.erase("Content-Length");
            response.set_header("Content-Length", std::to_string(response.body.size()));
        }
        if (request.method == "HEAD")
            response.headers.erase("Accept-Ranges");
    });
    std::cerr << "Minify C++ 监听 " << config.listen << "，并发 " << config.workers
              << "，共享缓存 " << config.shared_cache_dir << "，PHP 回退服务"
              << (config.compat_origin.empty() ? "未配置" : "已配置") << '\n';
    return server.listen(host, port) ? 0 : 1;
}
} // namespace
} // namespace minify

int main() {
    std::signal(SIGPIPE, SIG_IGN);
    try {
        return minify::run();
    } catch (const std::exception &error) {
        std::cerr << "启动失败，" << error.what() << '\n';
        return 1;
    }
}
