#pragma once
#include "minify.hpp"

extern "C" void static_cache_name(const unsigned char *query, size_t len, char *output);

namespace minify {
using Inputs = std::vector<std::optional<std::string>>;
Inputs prepare(const Config &cfg, Selection &selection);
std::string read_file(const fs::path &path);
std::string gzip(std::string_view input, int level);
std::string combine(const Config &cfg, const Selection &selection, const Inputs &inputs, bool debug);
} // namespace minify
