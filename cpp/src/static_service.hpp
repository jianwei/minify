#pragma once

#include "minify.hpp"

#include <functional>
#include <httplib.h>

namespace minify {

void serve_static(const Config& cfg, const httplib::Request& request,
                  httplib::Response& response,
                  const std::function<std::string(Selection&)>& generate);

} // namespace minify
