// Standalone oracle for the string_escape pilot.
//
// Reads one hex-encoded byte string per line on stdin and writes the
// hex-encoded result of graphene::utilities::escape_string_for_c_source_code
// on stdout. Hex encoding keeps NUL and arbitrary bytes intact.
//
// Build (from the bitshares-core-rattle root):
//   g++ -std=c++14 -O2 -I libraries/utilities/include \
//       bitshares-core-rattle-code/crates/platform/util-strings/parity/oracle_main.cpp \
//       libraries/utilities/string_escape.cpp \
//       -o /tmp/string_escape_oracle

#include <graphene/utilities/string_escape.hpp>

#include <cstdint>
#include <iostream>
#include <string>

namespace {

std::string from_hex(const std::string& hex) {
    auto nibble = [](char c) -> int {
        if (c >= '0' && c <= '9') return c - '0';
        if (c >= 'a' && c <= 'f') return c - 'a' + 10;
        if (c >= 'A' && c <= 'F') return c - 'A' + 10;
        return -1;
    };
    std::string out;
    out.reserve(hex.size() / 2);
    for (std::size_t i = 0; i + 1 < hex.size(); i += 2) {
        int hi = nibble(hex[i]);
        int lo = nibble(hex[i + 1]);
        if (hi < 0 || lo < 0) break;
        out.push_back(static_cast<char>((hi << 4) | lo));
    }
    return out;
}

std::string to_hex(const std::string& bytes) {
    static const char* digits = "0123456789abcdef";
    std::string out;
    out.reserve(bytes.size() * 2);
    for (unsigned char c : bytes) {
        out.push_back(digits[c >> 4]);
        out.push_back(digits[c & 0x0f]);
    }
    return out;
}

}  // namespace

int main() {
    std::string line;
    while (std::getline(std::cin, line)) {
        if (!line.empty() && line.back() == '\r') line.pop_back();
        const std::string input = from_hex(line);
        std::cout << to_hex(graphene::utilities::escape_string_for_c_source_code(input))
                  << '\n';
    }
    return 0;
}
