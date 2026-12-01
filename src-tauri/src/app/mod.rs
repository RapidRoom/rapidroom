#[cfg(any(feature = "mcp", feature = "terminal", test))]
pub mod assistant_text;
pub mod bench;
pub mod launch_request;
pub mod logging;
pub mod memory_budget;
pub mod perf_trace;
pub mod settings;
pub mod state;
pub mod storage;
#[cfg(test)]
pub mod test_support;
pub mod video_notice;
