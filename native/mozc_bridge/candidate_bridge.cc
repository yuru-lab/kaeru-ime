// Private-pipe, serialized dictionary conversion worker. No session commits or OS IME integration.
#include <algorithm>
#include <cstdlib>
#include <chrono>
#include <iostream>
#include <string>
#include <utility>
#include <cstdint>
#include <sstream>
#include "base/system_util.h"
#include "composer/composer.h"
#include "config/config_handler.h"
#include "converter/converter_interface.h"
#include "converter/segments.h"
#include "data_manager/data_manager.h"
#include "engine/engine.h"
#include "protocol/commands.pb.h"
#include "request/conversion_request.h"

static void Json(std::ostream& out, const std::string& s) {
  static const char hex[] = "0123456789abcdef";
  out << '"';
  for (unsigned char c : s) {
    if (c == '"' || c == '\\') out << '\\' << c;
    else if (c < 32) out << "\\u00" << hex[c >> 4] << hex[c & 15];
    else out << c;
  }
  out << '"';
}
namespace {
constexpr uint32_t kMaxFrame = 4096;
constexpr uint32_t kMaxResponse = 512 * 1024;
uint64_t ReadLE(const char* bytes, int n) {
  uint64_t value = 0;
  for (int i = 0; i < n; ++i) value |= uint64_t(static_cast<unsigned char>(bytes[i])) << (8 * i);
  return value;
}
void AppendLE(std::string& out, uint64_t value, int n) {
  for (int i = 0; i < n; ++i) out.push_back(char(value >> (8 * i)));
}
void Frame(uint64_t id, uint32_t status, uint64_t elapsed_us, const std::string& body) {
  if (body.size() > kMaxResponse - 24) { Frame(id, 5, elapsed_us, "response_too_large"); return; }
  std::string frame;
  AppendLE(frame, 24 + body.size(), 4);
  frame.push_back(1); frame.push_back(char(0x80));
  AppendLE(frame, 0, 2); AppendLE(frame, id, 8);
  AppendLE(frame, status, 4); AppendLE(frame, elapsed_us, 8);
  frame += body;
  std::cout.write(frame.data(), frame.size());
  std::cout.flush();
}
void Error(uint64_t id, const char* code) { Frame(id, 1, 0, code); }
// Preserve the host's Unicode contract: strict UTF-8, no C0/C1 controls.
bool ValidReading(const std::string& text) {
  if (text.empty() || text.size() > 512) return false;
  size_t count = 0;
  for (size_t i = 0; i < text.size();) {
    const auto lead = static_cast<unsigned char>(text[i++]);
    uint32_t cp = 0;
    uint32_t minimum = 0;
    int remaining = 0;
    if (lead <= 0x7f) cp = lead;
    else if (lead >= 0xc2 && lead <= 0xdf) {
      cp = lead & 0x1f; remaining = 1; minimum = 0x80;
    } else if (lead >= 0xe0 && lead <= 0xef) {
      cp = lead & 0x0f; remaining = 2; minimum = 0x800;
    } else if (lead >= 0xf0 && lead <= 0xf4) {
      cp = lead & 0x07; remaining = 3; minimum = 0x10000;
    } else return false;
    if (i + remaining > text.size()) return false;
    for (int j = 0; j < remaining; ++j) {
      const auto continuation = static_cast<unsigned char>(text[i++]);
      if ((continuation & 0xc0) != 0x80) return false;
      cp = (cp << 6) | (continuation & 0x3f);
    }
    if (cp < minimum || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return false;
    if (cp <= 0x1f || (cp >= 0x7f && cp <= 0x9f)) return false;
    if (++count > 128) return false;
  }
  return true;
}
}
int main(int argc, char** argv) {
  if (argc != 4 || std::string(argv[1]) != "--stdio") {
    std::cerr << "usage: mozc_candidate_bridge --stdio DATA PROFILE_DIR\n";
    return 2;
  }
  const auto init_start = std::chrono::steady_clock::now();
  // Parent must provide a fresh private directory and remove it after exit.
  setenv("HOME", argv[3], 1);
  setenv("XDG_CONFIG_HOME", argv[3], 1);
  mozc::SystemUtil::SetUserProfileDirectory(argv[3]);
  auto data = mozc::DataManager::CreateFromFile(argv[2]);
  if (!data.ok()) { std::cerr << data.status() << '\n'; return 3; }
  auto engine = mozc::Engine::CreateEngine(*std::move(data));
  if (!engine.ok()) { std::cerr << engine.status() << '\n'; return 3; }
  const auto init_end = std::chrono::steady_clock::now();
  Frame(0, 0, std::chrono::duration_cast<std::chrono::microseconds>(init_end - init_start).count(), "ready");
  while (std::cout) {
    char header[4];
    std::cin.read(header, 4);
    if (std::cin.gcount() == 0 && std::cin.eof()) return 0;
    if (std::cin.gcount() != 4) { Error(0, "truncated_frame"); return 5; }
    const uint32_t length = ReadLE(header, 4);
    if (length > kMaxFrame) { Error(0, "frame_too_large"); return 5; }
    std::string body(length, '\0');
    std::cin.read(body.data(), length);
    if (std::cin.gcount() != length) { Error(0, "truncated_frame"); return 5; }
    if (length < 12) { Error(0, "invalid_frame"); continue; }
    const uint64_t id = ReadLE(body.data() + 4, 8);
    if (body[0] != 1) { Error(id, "unsupported_version"); continue; }
    if (body[2] || body[3]) { Error(id, "invalid_reserved"); continue; }
    if (body[1] == 3 && length == 12) { Frame(id, 0, 0, "shutdown"); return 0; }
    if (body[1] != 1) { Error(id, "unsupported_kind"); continue; }
    if (length < 21) { Error(id, "invalid_frame"); continue; }
    const uint32_t limit = ReadLE(body.data() + 12, 4);
    const uint32_t scope = ReadLE(body.data() + 16, 4);
    if (scope > 1) { Error(id, "input_scope_blocked"); continue; }
    if (limit < 1 || limit > 64) { Error(id, "invalid_limit"); continue; }
    const std::string reading = body.substr(20);
    if (!ValidReading(reading)) { Error(id, "invalid_reading"); continue; }
    std::ostringstream out;
  auto config = mozc::config::ConfigHandler::DefaultConfig();
  config.set_incognito_mode(true);
  mozc::commands::Request request;
  mozc::composer::Composer composer(request, config);
  composer.SetPreeditTextForTestOnly(reading);
  mozc::ConversionRequest::Options options = {
      .request_type = mozc::ConversionRequest::CONVERSION,
      .max_conversion_candidates_size = 200,
      .create_partial_candidates = false,
  };
  const auto conversion = mozc::ConversionRequestBuilder()
      .SetComposer(composer).SetRequestView(request).SetConfigView(config)
      .SetOptions(std::move(options)).Build();
  mozc::Segments segments;
  const auto conversion_start = std::chrono::steady_clock::now();
  if (!(*engine)->GetConverter()->StartConversion(conversion, &segments)) { Frame(id, 5, 0, "conversion_failed"); continue; }
  const auto conversion_end = std::chrono::steady_clock::now();
  out << "{\"format_version\":1,\"backend\":\"mozc_converter\",\"mozc_revision\":\"c4ed4683fb400b240e81d0a3895d024e3e21325e\",\"reading\":";
  Json(out, reading);
  out << ",\"timings\":{\"initialization_us\":"
      << std::chrono::duration_cast<std::chrono::microseconds>(init_end - init_start).count()
      << ",\"conversion_us\":"
      << std::chrono::duration_cast<std::chrono::microseconds>(conversion_end - conversion_start).count()
      << "},\"segments\":[";
  int si = 0;
  for (const auto& segment : segments.conversion_segments()) {
    if (si) out << ',';
    out << "{\"index\":" << si++ << ",\"reading\":";
    Json(out, std::string(segment.key()));
    out << ",\"total_candidates\":" << segment.candidates_size() << ",\"candidates\":[";
    for (int i = 0; i < std::min<int>(limit, segment.candidates_size()); ++i) {
      const auto& c = segment.candidate(i);
      if (i) out << ',';
      out << "{\"index\":" << i << ",\"text\":"; Json(out, c.value);
      out << ",\"cost\":" << c.cost << ",\"content_reading\":"; Json(out, c.content_key);
      out << ",\"content_text\":"; Json(out, c.content_value);
      out << '}';
    }
    out << "]}";
  }
  out << "]}";
  Frame(id, 0, std::chrono::duration_cast<std::chrono::microseconds>(conversion_end - conversion_start).count(), out.str());
  if (!std::cout) return 6;
  }
}
