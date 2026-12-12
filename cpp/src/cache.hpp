#pragma once

#include "transform.hpp"
#include <memory>

namespace minify {
std::string read_snapshot(const fs::path &path);

class Cache {
  public:
    explicit Cache(const Config &config);
    ~Cache();

    std::string generate(const Config &config, const Selection &selection, Inputs &inputs,
                         bool debug, bool encoded);

  private:
    struct State;
    std::unique_ptr<State> state_;
};
} // namespace minify
