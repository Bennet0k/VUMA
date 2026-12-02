// SPDX-License-Identifier: MPL-2.0

#pragma once

#include "compute.hpp"
#include <string_view>

static constexpr unsigned MaxRuns = 8;

struct Run {
    UINT start;
    UINT length;
};

template <class Char>
static UINT parse_number(std::basic_string_view<Char> text) {
    if (text.empty() || text.size() > 4) throw std::runtime_error("Invalid byte range");
    UINT value = 0;
    for (const auto digit : text) {
        if (digit < '0' || digit > '9') throw std::runtime_error("Invalid byte range");
        value = value * 10 + UINT(digit - '0');
    }
    return value;
}

struct PatchPlan {
    std::vector<Run> runs;
    UINT bytes = 0;

    template <class Char>
    void add(std::basic_string_view<Char> text) {
        const auto separator = text.find(':');
        if (separator == text.npos || runs.size() == MaxRuns) throw std::runtime_error("Invalid byte range");
        const auto start = parse_number(text.substr(0, separator));
        const auto length = parse_number(text.substr(separator + 1));
        if (!length || start + length > Payload ||
            (!runs.empty() && start < runs.back().start + runs.back().length))
            throw std::runtime_error("Overlapping or out-of-bounds byte range");
        runs.push_back({start, length});
        bytes += length;
    }
};
