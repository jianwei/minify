#pragma once

#include "minify.hpp"

#include <httplib.h>

namespace minify::protocol {

std::string http_date(int64_t seconds);
std::optional<int64_t> parse_http_date(std::string_view raw_date);
bool debug(const Config& config, const httplib::Request& request, std::string_view query);
std::string encoding(const Config& config, const httplib::Request& request);
bool conditional(const Config& config, const httplib::Request& request,
                 httplib::Response& response, std::string_view query,
                 int64_t mtime, bool debug);
void respond(const Config& config, const httplib::Request& request,
             httplib::Response& response, std::string_view query, Kind kind,
             int64_t mtime, bool debug, std::string body);
void error(httplib::Response& response, int status);
void no_sources(httplib::Response& response);
void redirect(httplib::Response& response, std::string location);

} // namespace minify::protocol
