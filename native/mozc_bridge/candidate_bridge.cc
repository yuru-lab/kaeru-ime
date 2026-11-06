// Standalone dictionary-backed Mozc converter. No OS IME or IPC integration.
#include <algorithm>
#include <cstdlib>
#include <chrono>
#include <iostream>
#include <string>
#include <utility>
#include "base/system_util.h"
#include "composer/composer.h"
#include "config/config_handler.h"
#include "converter/converter_interface.h"
#include "converter/segments.h"
#include "data_manager/data_manager.h"
#include "engine/engine.h"
#include "protocol/commands.pb.h"
#include "request/conversion_request.h"

static void Json(const std::string& s) {
  static const char hex[] = "0123456789abcdef";
  std::cout << '"';
  for (unsigned char c : s) {
    if (c == '"' || c == '\\') std::cout << '\\' << c;
    else if (c < 32) std::cout << "\\u00" << hex[c >> 4] << hex[c & 15];
    else std::cout << c;
  }
  std::cout << '"';
}
int main(int argc, char** argv) {
  if (argc < 4 || argc > 5) {
    std::cerr << "usage: mozc_candidate_bridge DATA PROFILE_DIR READING [LIMIT=16]\n";
    return 2;
  }
  char* end = nullptr;
  long parsed = argc == 5 ? std::strtol(argv[4], &end, 10) : 16;
  if (parsed < 1 || parsed > 64 || (argc == 5 && (!*argv[4] || *end)) || !*argv[3]) return 2;
  int limit = static_cast<int>(parsed);
  const auto init_start = std::chrono::steady_clock::now();
  mozc::SystemUtil::SetUserProfileDirectory(argv[2]);
  auto data = mozc::DataManager::CreateFromFile(argv[1]);
  if (!data.ok()) { std::cerr << data.status() << '\n'; return 3; }
  auto engine = mozc::Engine::CreateEngine(*std::move(data));
  if (!engine.ok()) { std::cerr << engine.status() << '\n'; return 3; }
  const auto init_end = std::chrono::steady_clock::now();
  auto config = mozc::config::ConfigHandler::DefaultConfig();
  config.set_incognito_mode(true);
  mozc::commands::Request request;
  mozc::composer::Composer composer(request, config);
  composer.SetPreeditTextForTestOnly(argv[3]);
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
  if (!(*engine)->GetConverter()->StartConversion(conversion, &segments)) return 4;
  const auto conversion_end = std::chrono::steady_clock::now();
  std::cout << "{\"format_version\":1,\"backend\":\"mozc_converter\",\"mozc_revision\":\"c4ed4683fb400b240e81d0a3895d024e3e21325e\",\"reading\":";
  Json(argv[3]);
  std::cout << ",\"timings\":{\"initialization_us\":"
      << std::chrono::duration_cast<std::chrono::microseconds>(init_end - init_start).count()
      << ",\"conversion_us\":"
      << std::chrono::duration_cast<std::chrono::microseconds>(conversion_end - conversion_start).count()
      << "},\"segments\":[";
  int si = 0;
  for (const auto& segment : segments.conversion_segments()) {
    if (si) std::cout << ',';
    std::cout << "{\"index\":" << si++ << ",\"reading\":";
    Json(std::string(segment.key()));
    std::cout << ",\"total_candidates\":" << segment.candidates_size() << ",\"candidates\":[";
    for (int i = 0; i < std::min<int>(limit, segment.candidates_size()); ++i) {
      const auto& c = segment.candidate(i);
      if (i) std::cout << ',';
      std::cout << "{\"index\":" << i << ",\"text\":"; Json(c.value);
      std::cout << ",\"cost\":" << c.cost << ",\"content_reading\":"; Json(c.content_key);
      std::cout << ",\"content_text\":"; Json(c.content_value);
      std::cout << '}';
    }
    std::cout << "]}";
  }
  std::cout << "]}\n";
}
