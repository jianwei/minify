#include "cache.hpp"

#include <array>
#include <cerrno>
#include <cstring>
#include <ctime>
#include <dirent.h>
#include <fcntl.h>
#include <fstream>
#include <future>
#include <iostream>
#include <limits>
#include <list>
#include <mutex>
#include <openssl/evp.h>
#include <openssl/rand.h>
#include <sys/file.h>
#include <sys/stat.h>
#include <tuple>
#include <unistd.h>
#include <unordered_map>
#include <utility>

namespace minify {
namespace {
using Digest = std::array<unsigned char, 32>;
using Bytes = std::shared_ptr<const std::string>;
constexpr std::uint64_t mib = 1024 * 1024;
constexpr std::string_view magic = "MCACHE01";
constexpr std::size_t header_size = magic.size() + Digest{}.size();

std::uint64_t budget(std::uint64_t value) {
    return std::min(value, std::numeric_limits<std::uint64_t>::max() / mib) * mib;
}

std::uint64_t artifact_budget(std::uint64_t memory_mib) {
    const auto available = budget(memory_mib);
    return available - available / 4;
}

struct DigestHash {
    std::size_t operator()(const Digest &key) const noexcept {
        std::size_t hash = 0;
        std::memcpy(&hash, key.data(), sizeof(hash));
        return hash;
    }
};

class Hasher {
  public:
    Hasher() : ctx_(EVP_MD_CTX_new(), EVP_MD_CTX_free) {
        if (!ctx_ || EVP_DigestInit_ex(ctx_.get(), EVP_sha256(), nullptr) != 1)
            fail();
    }
    void bytes(const void *data, std::size_t count) {
        if (EVP_DigestUpdate(ctx_.get(), data, count) != 1)
            fail();
    }
    void bytes(const Digest &value) { bytes(value.data(), value.size()); }
    void bytes(std::string_view value) { bytes(value.data(), value.size()); }
    void byte(unsigned char value) { bytes(&value, 1); }
    void field(std::string_view value) {
        const std::uint64_t length = value.size();
        bytes(&length, sizeof(length));
        bytes(value);
    }
    Digest digest() {
        Digest value{};
        if (EVP_DigestFinal_ex(ctx_.get(), value.data(), nullptr) != 1)
            fail();
        return value;
    }

  private:
    std::unique_ptr<EVP_MD_CTX, decltype(&EVP_MD_CTX_free)> ctx_;
    [[noreturn]] static void fail() { throw std::runtime_error("无法计算 SHA-256"); }
};

Digest sha(std::string_view input) {
    Digest value{};
    if (EVP_Digest(input.data(), input.size(), value.data(), nullptr, EVP_sha256(), nullptr) != 1) {
        throw std::runtime_error("无法计算 SHA-256");
    }
    return value;
}

template <std::size_t N> std::string hex(const std::array<unsigned char, N> &input) {
    static constexpr std::string_view digits = "0123456789abcdef";
    std::string result(N * 2, '\0');
    for (std::size_t i = 0; i < N; ++i) {
        result[2 * i] = digits[input[i] >> 4];
        result[2 * i + 1] = digits[input[i] & 0x0f];
    }
    return result;
}

bool is_hex(std::string_view value) {
    return std::all_of(value.begin(), value.end(),
                       [](char c) { return (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f'); });
}

struct Stamp {
    std::uint64_t device, inode, size;
    std::int64_t mtime, mtime_ns, ctime, ctime_ns;
    bool operator==(const Stamp &) const = default;
};

struct StampHash {
    std::size_t operator()(const Stamp &stamp) const noexcept {
        std::size_t hash = std::hash<std::uint64_t>{}(stamp.inode);
        for (auto value :
             {stamp.device, stamp.size, std::uint64_t(stamp.mtime), std::uint64_t(stamp.mtime_ns),
              std::uint64_t(stamp.ctime), std::uint64_t(stamp.ctime_ns)}) {
            hash ^= std::hash<std::uint64_t>{}(value) + 0x9e3779b9 + (hash << 6) + (hash >> 2);
        }
        return hash;
    }
};

Stamp stamp(const fs::path &path) {
    struct stat meta {};
    if (::lstat(path.c_str(), &meta) != 0 || !S_ISREG(meta.st_mode) || meta.st_size < 0) {
        throw Unsupported("资源文件已变化");
    }
#ifdef __APPLE__
    const auto modified = meta.st_mtimespec, changed = meta.st_ctimespec;
#else
    const auto modified = meta.st_mtim, changed = meta.st_ctim;
#endif
    return {std::uint64_t(meta.st_dev),
            std::uint64_t(meta.st_ino),
            std::uint64_t(meta.st_size),
            modified.tv_sec,
            modified.tv_nsec,
            changed.tv_sec,
            changed.tv_nsec};
}

std::string read_stable(const fs::path &path, const Stamp &before) {
    auto body = read_file(path);
    if (body.size() != before.size || stamp(path) != before) {
        throw Unsupported("资源文件在读取时变化");
    }
    return body;
}

bool can_reuse_stamp(const Stamp &stamp, const timespec &now) {
    // 细粒度结构体不能保证所在文件系统的时间精度。近期变化允许同一时间戳内写多次。
    return stamp.ctime < now.tv_sec - 1 ||
           (stamp.ctime == now.tv_sec - 1 && stamp.ctime_ns < now.tv_nsec);
}

template <typename Key, typename Value, typename Hash> class Lru {
  public:
    explicit Lru(std::uint64_t limit) : limit_(limit) {}
    std::optional<Value> get(const Key &key) {
        const auto linked = index_.find(key);
        if (linked == index_.end())
            return std::nullopt;
        entries_.splice(entries_.begin(), entries_, linked->second);
        return linked->second->value;
    }
    void put(const Key &key, Value value, std::uint64_t cost) {
        if (cost > limit_)
            return;
        if (get(key))
            return;
        while (used_ > limit_ - cost) {
            const auto &old = entries_.back();
            used_ -= old.cost;
            index_.erase(old.key);
            entries_.pop_back();
        }
        entries_.push_front({key, std::move(value), cost});
        try {
            index_.emplace(key, entries_.begin());
        } catch (...) {
            entries_.pop_front();
            throw;
        }
        used_ += cost;
    }

  private:
    struct Entry {
        Key key;
        Value value;
        std::uint64_t cost;
    };
    const std::uint64_t limit_;
    std::uint64_t used_ = 0;
    std::list<Entry> entries_;
    std::unordered_map<Key, typename std::list<Entry>::iterator, Hash> index_;
};

class Fd {
  public:
    explicit Fd(int value = -1) noexcept : value_(value) {}
    ~Fd() {
        if (value_ >= 0)
            ::close(value_);
    }
    Fd(const Fd &) = delete;
    Fd &operator=(const Fd &) = delete;
    Fd(Fd &&other) noexcept : value_(std::exchange(other.value_, -1)) {}
    Fd &operator=(Fd &&other) noexcept {
        if (this != &other) {
            if (value_ >= 0)
                ::close(value_);
            value_ = std::exchange(other.value_, -1);
        }
        return *this;
    }
    int get() const { return value_; }
    explicit operator bool() const { return value_ >= 0; }

  private:
    int value_;
};

bool read_all(int fd, char *data, std::size_t length) {
    while (length != 0) {
        const auto count = ::read(fd, data, std::min<std::size_t>(length, 1048576));
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return false;
        data += count;
        length -= count;
    }
    return true;
}

bool write_all(int fd, const char *data, std::size_t length) {
    while (length != 0) {
        const auto count = ::write(fd, data, std::min<std::size_t>(length, 1048576));
        if (count < 0 && errno == EINTR)
            continue;
        if (count <= 0)
            return false;
        data += count;
        length -= count;
    }
    return true;
}

std::optional<struct stat> regular(int fd) {
    struct stat meta {};
    if (::fstat(fd, &meta) != 0 || !S_ISREG(meta.st_mode) || meta.st_nlink != 1 ||
        meta.st_size < 0) {
        return std::nullopt;
    }
    return meta;
}

struct Tally {
    std::uint64_t bytes = 0;
    Digest checksum{};
};

std::optional<std::uint64_t> read_tally(int fd) {
    Tally record;
    if (::lseek(fd, 0, SEEK_SET) < 0 ||
        !read_all(fd, reinterpret_cast<char *>(&record), sizeof(record))) {
        return std::nullopt;
    }
    const std::string_view bytes{reinterpret_cast<const char *>(&record.bytes),
                                 sizeof(record.bytes)};
    if (record.checksum != sha(bytes))
        return std::nullopt;
    return record.bytes;
}

bool write_tally(int fd, std::uint64_t bytes) {
    const Tally record{bytes, sha({reinterpret_cast<const char *>(&bytes), sizeof(bytes)})};
    return ::lseek(fd, 0, SEEK_SET) >= 0 &&
           write_all(fd, reinterpret_cast<const char *>(&record), sizeof(record));
}

Digest checksum(const Digest &key, std::string_view body) {
    Hasher input;
    input.bytes(key);
    input.bytes(body);
    return input.digest();
}

struct PendingFile {
    int directory;
    std::string path;
    Fd fd;
    bool published = false;
    ~PendingFile() {
        if (fd && !published)
            ::unlinkat(directory, path.c_str(), 0);
    }
};

class Disk {
  public:
    Disk(const fs::path &root, std::uint64_t limit) : limit_(limit) {
        if (limit == 0 || root.empty())
            return;
        std::error_code error;
        fs::create_directories(root, error);
        if (error)
            return;
        const auto path = root / "cpp-v1";
        if (::mkdir(path.c_str(), 0700) != 0 && errno != EEXIST)
            return;
        dir_ = Fd(::open(path.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC));
        if (!dir_)
            return;
        try {
            const auto lock = lock_namespace();
            const auto size = lock ? trim(limit_) : std::nullopt;
            if (!size || !write_tally(lock.get(), *size))
                dir_ = Fd{};
        } catch (const std::exception &) {
            dir_ = Fd{};
        }
    }

    Bytes get(const Digest &key) const {
        if (!dir_)
            return {};
        try {
            const auto name = hex(key) + ".cache";
            Fd entry(
                ::openat(dir_.get(), name.c_str(), O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC));
            const auto meta = entry ? regular(entry.get()) : std::nullopt;
            if (!meta || std::uint64_t(meta->st_size) < header_size ||
                std::uint64_t(meta->st_size) > limit_)
                return {};
            std::array<char, header_size> header{};
            if (!read_all(entry.get(), header.data(), header.size()) ||
                std::string_view(header.data(), magic.size()) != magic)
                return {};
            auto body = std::make_shared<std::string>();
            const auto length = std::uint64_t(meta->st_size) - header_size;
            if (length > body->max_size())
                return {};
            body->resize(static_cast<std::size_t>(length));
            if (!read_all(entry.get(), body->data(), body->size()))
                return {};
            const auto expected = checksum(key, *body);
            if (std::memcmp(header.data() + magic.size(), expected.data(), expected.size()) != 0)
                return {};
            return body;
        } catch (const std::exception &) {
            return {};
        }
    }

    void put(const Digest &key, std::string_view body) const {
        if (!dir_ || limit_ < header_size || body.size() > limit_ - header_size)
            return;
        try {
            store(key, body);
        } catch (const std::exception &) {
            // 磁盘不可用时，调用方仍可使用本次计算出的产物。
        }
    }

  private:
    const std::uint64_t limit_;
    Fd dir_;

    Fd lock_namespace() const {
        Fd lock(::openat(dir_.get(), ".quota", O_CREAT | O_RDWR | O_NOFOLLOW | O_CLOEXEC, 0600));
        if (!lock || !regular(lock.get()))
            return Fd{};
        int result;
        do {
            result = ::flock(lock.get(), LOCK_EX);
        } while (result != 0 && errno == EINTR);
        return result == 0 ? std::move(lock) : Fd{};
    }

    void store(const Digest &key, std::string_view body) const {
        const auto digest = checksum(key, body);
        const auto lock = lock_namespace();
        if (!lock)
            return;
        const std::uint64_t size = body.size() + header_size;
        auto used = read_tally(lock.get());
        if (!used || *used > limit_ - size) {
            const auto allowed = limit_ - size;
            used = trim(allowed - std::min(allowed, limit_ / 8));
        }
        if (!used || !write_tally(lock.get(), *used + size))
            return;
        std::array<unsigned char, 8> random{};
        if (RAND_bytes(random.data(), random.size()) != 1)
            return;
        const auto name = ".part-" + hex(random);
        PendingFile tmp{dir_.get(), name,
                        Fd(::openat(dir_.get(), name.c_str(),
                                    O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW | O_CLOEXEC, 0600))};
        if (!tmp.fd || !write_all(tmp.fd.get(), magic.data(), magic.size()) ||
            !write_all(tmp.fd.get(), reinterpret_cast<const char *>(digest.data()),
                       digest.size()) ||
            !write_all(tmp.fd.get(), body.data(), body.size()))
            return;
        const auto target = hex(key) + ".cache";
        struct stat previous {};
        const auto replaced =
            ::fstatat(dir_.get(), target.c_str(), &previous, AT_SYMLINK_NOFOLLOW) == 0 &&
                    S_ISREG(previous.st_mode) && previous.st_size >= 0
                ? std::uint64_t(previous.st_size)
                : 0;
        if (::renameat(dir_.get(), name.c_str(), dir_.get(), target.c_str()) == 0) {
            tmp.published = true;
            write_tally(lock.get(), *used + size - std::min(*used, replaced));
        }
    }

    std::optional<std::uint64_t> trim(std::uint64_t limit) const {
        // 使用已经打开的目录描述符，不在重命名或软链切换时访问其他目录。
        const int fd = ::openat(dir_.get(), ".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
        if (fd < 0)
            return std::nullopt;
        DIR *stream = ::fdopendir(fd);
        if (!stream) {
            ::close(fd);
            return std::nullopt;
        }
        struct CloseDirectory {
            void operator()(DIR *value) const noexcept { ::closedir(value); }
        };
        const std::unique_ptr<DIR, CloseDirectory> directory(stream);
        std::vector<std::tuple<std::int64_t, std::int64_t, std::string, std::uint64_t>> entries;
        std::uint64_t used = 0;
        while (true) {
            errno = 0;
            const auto *item = ::readdir(directory.get());
            if (!item) {
                if (errno != 0)
                    return std::nullopt;
                break;
            }
            const std::string_view name = item->d_name;
            const bool entry =
                name.size() == 70 && name.ends_with(".cache") && is_hex(name.substr(0, 64));
            const bool partial =
                name.size() == 22 && name.starts_with(".part-") && is_hex(name.substr(6));
            if (!entry && !partial)
                continue;
            struct stat meta {};
            if (::fstatat(dir_.get(), item->d_name, &meta, AT_SYMLINK_NOFOLLOW) != 0)
                return std::nullopt;
            if (!S_ISREG(meta.st_mode) || meta.st_nlink != 1 || meta.st_size < 0)
                continue;
            if (partial) {
                if (::unlinkat(dir_.get(), item->d_name, 0) != 0)
                    return std::nullopt;
                continue;
            }
            const auto length = std::uint64_t(meta.st_size);
            if (length > std::numeric_limits<std::uint64_t>::max() - used)
                return std::nullopt;
            used += length;
#ifdef __APPLE__
            const auto modified = meta.st_mtimespec;
#else
            const auto modified = meta.st_mtim;
#endif
            entries.emplace_back(modified.tv_sec, modified.tv_nsec, name, length);
        }
        if (used > limit)
            std::sort(entries.begin(), entries.end());
        for (const auto &[seconds, nanos, name, length] : entries) {
            if (used <= limit)
                break;
            if (::unlinkat(dir_.get(), name.c_str(), 0) != 0)
                return std::nullopt;
            used -= length;
        }
        return used;
    }
};

Digest plain_key(const Config &config, const Selection &selection,
                 const std::vector<Digest> &sources) {
    Hasher key;
    key.bytes("minify-cpp-v1");
    key.byte(static_cast<unsigned char>(selection.kind));
    key.byte(selection.missing);
    key.byte(config.concat_only);
    key.byte(config.rewrite_css_uris);
    key.byte(config.bubble_css_imports);
    for (std::size_t index = 0; index < sources.size(); ++index) {
        const auto &source = selection.sources[index];
        key.field(source.logical);
        if (selection.kind == Kind::Css && config.rewrite_css_uris) {
            key.field(public_directory(config, source.path));
        }
        key.byte(source.skip);
        key.bytes(sources[index]);
    }
    return key.digest();
}

std::optional<Digest> shared_key(const Config &config, const Selection &selection) {
    std::string data;
    auto field = [&](std::string_view value) {
        const std::uint32_t length = static_cast<std::uint32_t>(value.size());
        data.push_back(static_cast<char>(length >> 24));
        data.push_back(static_cast<char>(length >> 16));
        data.push_back(static_cast<char>(length >> 8));
        data.push_back(static_cast<char>(length));
        data.append(value);
    };
    field("minify-shared-v1");
    field(selection.kind == Kind::Js ? "js" : "css");
    field(std::to_string(config.encode_level));
    field(config.concat_only ? "1" : "0");
    field(config.rewrite_css_uris ? "1" : "0");
    field(config.bubble_css_imports ? "1" : "0");
    field(config.charset);
    field(selection.missing ? "1" : "0");
    field(std::to_string(selection.sources.size()));
    for (const auto &source : selection.sources) {
        std::string directory;
        if (selection.kind == Kind::Css) {
            directory = public_directory(config, source.path);
            if (directory.empty())
                return std::nullopt;
        }
        field(source.path.generic_string());
        field(directory);
        field(source.skip ? "1" : "0");
        field(std::to_string(source.device));
        field(std::to_string(source.inode));
        field(std::to_string(source.size));
        field(std::to_string(source.mtime));
        field(std::to_string(source.ctime));
    }
    return sha(data);
}

Digest encoding_key(const Digest &plain, int level) {
    Hasher key;
    key.bytes("gzip");
    key.bytes(plain);
    key.byte(static_cast<unsigned char>(level));
    return key.digest();
}
} // namespace

std::string read_snapshot(const fs::path &path) {
    try {
        return read_stable(path, stamp(path));
    } catch (const std::runtime_error &) {
        throw Unsupported("无法稳定读取静态源文件");
    }
}

class SharedDisk {
  public:
    explicit SharedDisk(const fs::path &root) {
        std::error_code error;
        const auto directory = root / "shared-v1";
        fs::create_directories(directory, error);
        if (!error)
            directory_ = directory;
        if (std::getenv("MINIFY_CACHE_DEBUG"))
            std::cerr << "shared dir " << directory_ << " error=" << error.message() << '\n';
    }

    Bytes get(const Digest &key, bool gzip) const {
        if (directory_.empty())
            return {};
        std::ifstream file(directory_ / (hex(key) + (gzip ? ".gz" : "") + ".cache"),
                           std::ios::binary);
        if (!file)
            return {};
        std::string body((std::istreambuf_iterator<char>(file)), std::istreambuf_iterator<char>());
        if (!file.good() && !file.eof())
            return {};
        return std::make_shared<const std::string>(std::move(body));
    }

    void put(const Digest &key, bool gzip, std::string_view body) const {
        if (directory_.empty()) {
            if (std::getenv("MINIFY_CACHE_DEBUG"))
                std::cerr << "shared put skipped: empty directory\n";
            return;
        }
        std::error_code directory_error;
        fs::create_directories(directory_, directory_error);
        if (directory_error)
            return;
        std::array<unsigned char, 8> random{};
        if (RAND_bytes(random.data(), random.size()) != 1)
            return;
        const auto temporary = directory_ / (".part-" + hex(random));
        std::ofstream file(temporary, std::ios::binary | std::ios::trunc);
        if (!file) {
            if (std::getenv("MINIFY_CACHE_DEBUG"))
                std::cerr << "shared put open failed " << temporary << '\n';
            return;
        }
        file.write(body.data(), static_cast<std::streamsize>(body.size()));
        file.close();
        if (!file) {
            std::error_code ignored;
            fs::remove(temporary, ignored);
            return;
        }
        std::error_code error;
        fs::rename(temporary, directory_ / (hex(key) + (gzip ? ".gz" : "") + ".cache"), error);
        if (error) {
            if (std::getenv("MINIFY_CACHE_DEBUG"))
                std::cerr << "shared put rename failed " << error.message() << '\n';
            std::error_code ignored;
            fs::remove(temporary, ignored);
        }
    }

  private:
    fs::path directory_;
};

struct Cache::State {
    explicit State(const Config &config)
        : artifacts(artifact_budget(config.memory_mib)),
          disk(config.cache_dir, config.shared_cache_dir.empty() ? budget(config.disk_mib) : 0) {
        if (!config.shared_cache_dir.empty())
            shared.emplace(config.shared_cache_dir);
    }

    void remember(const Digest &key, const Bytes &bytes) {
        const std::lock_guard guard(mutex);
        if (bytes->size() <= std::numeric_limits<std::uint64_t>::max() - 128)
            artifacts.put(key, bytes, bytes->size() + 128);
    }

    std::mutex mutex;
    Lru<Stamp, Digest, StampHash> fingerprints{16384};
    Lru<Digest, Bytes, DigestHash> artifacts;
    std::unordered_map<Digest, std::shared_future<Bytes>, DigestHash> running;
    Disk disk;
    std::optional<SharedDisk> shared;

    Digest fingerprint(const fs::path &path, const Stamp &value, std::optional<std::string> &loaded,
                       bool reuse) {
        if (reuse) {
            const std::lock_guard guard(mutex);
            if (const auto cached = fingerprints.get(value))
                return *cached;
        }
        loaded = read_stable(path, value);
        const auto digest = sha(*loaded);
        if (reuse) {
            const std::lock_guard guard(mutex);
            fingerprints.put(value, digest, 1);
        }
        return digest;
    }

    template <typename Build> Bytes cached(const Digest &key, Build &&build) {
        std::shared_future<Bytes> future;
        std::optional<std::promise<Bytes>> owner;
        {
            const std::lock_guard guard(mutex);
            if (const auto cached = artifacts.get(key))
                return *cached;
            if (const auto found = running.find(key); found != running.end()) {
                future = found->second;
            } else {
                owner.emplace();
                future = owner->get_future().share();
                running.emplace(key, future);
            }
        }
        if (!owner)
            return future.get();
        try {
            auto result = shared ? Bytes{} : disk.get(key);
            if (!result) {
                result = std::make_shared<const std::string>(build());
                if (!shared)
                    disk.put(key, *result);
            }
            const std::lock_guard guard(mutex);
            const auto size = result->size();
            if (size <= std::numeric_limits<std::uint64_t>::max() - 128) {
                artifacts.put(key, result, size + 128);
            }
            owner->set_value(result);
            running.erase(key);
            return result;
        } catch (...) {
            const std::lock_guard guard(mutex);
            owner->set_exception(std::current_exception());
            running.erase(key);
            throw;
        }
    }
};

Cache::Cache(const Config &config) : state_(std::make_unique<State>(config)) {}
Cache::~Cache() = default;

std::string Cache::generate(const Config &config, const Selection &selection, Inputs &inputs,
                            bool debug, bool encoded) {
    if (inputs.size() != selection.sources.size()) {
        throw std::invalid_argument("资源列表与输入数量不一致");
    }
    if (debug) {
        for (std::size_t index = 0; index < inputs.size(); ++index) {
            if (!inputs[index]) {
                const auto &path = selection.sources[index].path;
                inputs[index] = read_stable(path, stamp(path));
            }
        }
        auto body = combine(config, selection, inputs, true);
        return encoded ? gzip(body, config.encode_level) : std::move(body);
    }
    std::vector<std::optional<Stamp>> stamps(inputs.size());
    Inputs prepared(inputs.size());
    std::vector<Digest> digests;
    digests.reserve(inputs.size());
    timespec now{};
    const bool have_time = ::clock_gettime(CLOCK_REALTIME, &now) == 0;
    for (std::size_t index = 0; index < inputs.size(); ++index) {
        if (inputs[index]) {
            digests.push_back(sha(*inputs[index]));
        } else {
            const auto &path = selection.sources[index].path;
            stamps[index] = stamp(path);
            const bool reuse = have_time && can_reuse_stamp(*stamps[index], now);
            digests.push_back(state_->fingerprint(path, *stamps[index], prepared[index], reuse));
        }
    }
    const auto key = plain_key(config, selection, digests);
    const auto shared_plain = state_->shared ? shared_key(config, selection) : std::nullopt;
    if (std::getenv("MINIFY_CACHE_DEBUG") && !selection.sources.empty()) {
        const auto &first = selection.sources.front();
        std::cerr << "shared " << (shared_plain ? hex(*shared_plain) : "none")
                  << " path=" << first.path << " mtime=" << first.mtime
                  << " ctime=" << first.ctime << " size=" << first.size
                  << " dev=" << first.device << " ino=" << first.inode << '\n';
    }
    if (encoded && shared_plain) {
        if (auto hit = state_->shared->get(*shared_plain, true)) {
            state_->remember(encoding_key(key, config.encode_level), hit);
            return *hit;
        }
    }
    const auto plain = [&] {
        return state_->cached(key, [&] {
            for (std::size_t index = 0; index < inputs.size(); ++index) {
                if (!inputs[index]) {
                    if (prepared[index]) {
                        inputs[index] = std::move(prepared[index]);
                    } else {
                        const auto &path = selection.sources[index].path;
                        auto body = read_stable(path, *stamps[index]);
                        if (sha(body) != digests[index])
                            throw Unsupported("资源指纹已变化");
                        inputs[index] = std::move(body);
                    }
                }
            }
            return combine(config, selection, inputs, false);
        });
    };
    const auto plain_bytes = [&]() -> std::string {
        if (shared_plain) {
            if (auto hit = state_->shared->get(*shared_plain, false)) {
                state_->remember(key, hit);
                return *hit;
            }
        }
        auto body = *plain();
        if (shared_plain)
            state_->shared->put(*shared_plain, false, body);
        return body;
    };
    if (!encoded)
        return plain_bytes();
    auto encoded_body = *state_->cached(encoding_key(key, config.encode_level),
                                        [&] { return gzip(plain_bytes(), config.encode_level); });
    if (shared_plain)
        state_->shared->put(*shared_plain, true, encoded_body);
    return encoded_body;
}
} // namespace minify
