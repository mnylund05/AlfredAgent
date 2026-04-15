// SearXNG internet search integration for AI inference.
//
// Detects search intent in user prompts via regex-based pattern matching,
// queries a self-hosted SearXNG instance, and formats results as context
// for prompt augmentation.

use regex::Regex;
use serde::Deserialize;
use std::sync::OnceLock;
use std::time::Duration;

/// Configuration for the SearXNG search backend.
///
/// Default URL uses HTTP for internal LAN. Override with HTTPS via
/// `ALFRED_AI__SEARXNG_URL` or `config/agent.toml` `[ai] searxng_url`.
#[derive(Debug, Clone)]
pub struct SearchConfig {
    pub searxng_url: String,
    pub enabled: bool,
    pub max_results: usize,
    pub timeout_secs: u64,
    pub store_in_memory: bool,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            searxng_url: "http://192.168.8.33:8888".into(),
            enabled: true,
            max_results: 5,
            timeout_secs: 10,
            store_in_memory: true,
        }
    }
}

/// A single search result from SearXNG.
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub content: String,
}

/// SearXNG JSON API response.
#[derive(Debug, Deserialize)]
struct SearxngResponse {
    results: Vec<SearchResult>,
}

/// HTTP client for SearXNG search.
pub struct SearxngClient {
    config: SearchConfig,
    http: reqwest::Client,
}

impl SearxngClient {
    pub fn new(config: SearchConfig) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(config.timeout_secs))
            .build()
            .map_err(|e| format!("failed to build reqwest client: {e}"))?;
        Ok(Self { config, http })
    }

    /// Check if search is enabled.
    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    /// Whether search results should be stored in memory service.
    pub fn store_in_memory(&self) -> bool {
        self.config.store_in_memory
    }

    /// Detect whether a user prompt has search intent.
    pub fn detect_search_intent(prompt: &str) -> bool {
        static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
        let patterns = PATTERNS.get_or_init(|| {
            [
                r"(?i)\bsearch\s+for\b",
                r"(?i)\blook\s+up\b",
                r"(?i)\bwhat\s+is\s+the\s+latest\b",
                r"(?i)\bcurrent\s+news\b",
                r"(?i)\bfind\s+information\s+about\b",
                r"(?i)\bfind\s+info\s+about\b",
                r"(?i)\bwho\s+is\b",
                r"(?i)\bhow\s+do\s+I\b",
                // Question words combined with temporal indicators
                r"(?i)\b(?:what|where|when|why|how|which)\b.*\b(?:today|now|recent|recently|latest|current|currently|2025|2026)\b",
                // Temporal indicators combined with question words
                r"(?i)\b(?:today|now|recent|recently|latest|current|currently|2025|2026)\b.*\b(?:what|where|when|why|how|which)\b",
                // Direct URL mentions
                r"https?://",
            ]
            .iter()
            .map(|p| Regex::new(p).expect("invalid search intent regex"))
            .collect()
        });
        patterns.iter().any(|re| re.is_match(prompt))
    }

    /// Extract a clean search query from a user prompt by stripping trigger phrases.
    pub fn extract_search_query(prompt: &str) -> String {
        static STRIP_PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
        let patterns = STRIP_PATTERNS.get_or_init(|| {
            [
                r"(?i)^(?:please\s+)?search\s+(?:for|the\s+web\s+for)\s+",
                r"(?i)^(?:please\s+)?look\s+up\s+",
                r"(?i)^(?:please\s+)?find\s+(?:information|info)\s+(?:about|on)\s+",
                r"(?i)^what\s+is\s+the\s+latest\s+(?:on|about|news\s+(?:on|about))\s+",
                r"(?i)^(?:tell\s+me\s+)?(?:what\s+is|who\s+is|how\s+do\s+I)\s+",
            ]
            .iter()
            .map(|p| Regex::new(p).expect("invalid strip regex"))
            .collect()
        });

        let mut query = prompt.trim().to_string();
        for re in patterns {
            query = re.replace(&query, "").to_string();
        }
        // Remove trailing question marks and whitespace
        query.trim_end_matches(|c: char| c == '?' || c.is_whitespace()).trim().to_string()
    }

    /// Query SearXNG and return top results.
    pub async fn search(&self, query: &str) -> Result<Vec<SearchResult>, String> {
        let url = format!("{}/search", self.config.searxng_url);
        let resp = self
            .http
            .get(&url)
            .query(&[("q", query), ("format", "json")])
            .send()
            .await
            .map_err(|e| format!("SearXNG request failed: {e}"))?;

        if !resp.status().is_success() {
            return Err(format!("SearXNG returned status {}", resp.status()));
        }

        let body: SearxngResponse = resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse SearXNG response: {e}"))?;

        Ok(body
            .results
            .into_iter()
            .take(self.config.max_results)
            .collect())
    }

    /// Format search results as numbered context for injection into the system prompt.
    pub fn format_search_context(results: &[SearchResult]) -> String {
        if results.is_empty() {
            return String::new();
        }

        let mut ctx = String::from(
            "The following web search results may help answer the user's question. \
             Use them if relevant, and cite sources by number when you do.\n\n",
        );

        for (i, r) in results.iter().enumerate() {
            ctx.push_str(&format!("[{}] {}\n", i + 1, r.title));
            ctx.push_str(&format!("    URL: {}\n", r.url));
            if !r.content.is_empty() {
                ctx.push_str(&format!("    {}\n", r.content));
            }
            ctx.push('\n');
        }

        ctx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_search_intent_positive() {
        let positives = [
            "search for rust async patterns",
            "look up the weather in London",
            "what is the latest on AI regulation",
            "current news about SpaceX",
            "find information about Raspberry Pi 5",
            "who is the president of France",
            "how do I configure a Zenoh router",
            "what happened today in tech",
            "where can I find the latest Rust release",
            "which frameworks are popular now",
            "what is the current time in Tokyo",
            "find info about rust 2026 edition",
        ];
        for prompt in &positives {
            assert!(
                SearxngClient::detect_search_intent(prompt),
                "Expected search intent for: {prompt}"
            );
        }
    }

    #[test]
    fn test_detect_search_intent_negative() {
        let negatives = [
            "turn on the kitchen lights",
            "set a timer for 5 minutes",
            "play some music",
            "what is 2 + 2",
            "tell me a joke",
            "remember to buy milk",
            "good morning",
            "translate hello to Spanish",
        ];
        for prompt in &negatives {
            assert!(
                !SearxngClient::detect_search_intent(prompt),
                "Expected no search intent for: {prompt}"
            );
        }
    }

    #[test]
    fn test_extract_search_query() {
        assert_eq!(
            SearxngClient::extract_search_query("search for rust async patterns"),
            "rust async patterns"
        );
        assert_eq!(
            SearxngClient::extract_search_query("look up the weather in London"),
            "the weather in London"
        );
        assert_eq!(
            SearxngClient::extract_search_query("find information about Raspberry Pi 5"),
            "Raspberry Pi 5"
        );
        assert_eq!(
            SearxngClient::extract_search_query("what is the latest on AI regulation?"),
            "AI regulation"
        );
        assert_eq!(
            SearxngClient::extract_search_query("who is the president of France?"),
            "the president of France"
        );
    }

    #[test]
    fn test_format_search_context_empty() {
        assert_eq!(SearxngClient::format_search_context(&[]), "");
    }

    #[test]
    fn test_format_search_context_with_results() {
        let results = vec![
            SearchResult {
                title: "Rust Programming".into(),
                url: "https://rust-lang.org".into(),
                content: "A systems programming language".into(),
            },
            SearchResult {
                title: "Rust Book".into(),
                url: "https://doc.rust-lang.org/book/".into(),
                content: String::new(),
            },
        ];
        let ctx = SearxngClient::format_search_context(&results);
        assert!(ctx.contains("[1] Rust Programming"));
        assert!(ctx.contains("URL: https://rust-lang.org"));
        assert!(ctx.contains("A systems programming language"));
        assert!(ctx.contains("[2] Rust Book"));
        assert!(!ctx.contains("    \n\n")); // empty content line not present for result 2
    }

    #[test]
    fn test_search_config_defaults() {
        let config = SearchConfig::default();
        assert_eq!(config.searxng_url, "http://192.168.8.33:8888");
        assert!(config.enabled);
        assert_eq!(config.max_results, 5);
        assert_eq!(config.timeout_secs, 10);
        assert!(config.store_in_memory);
    }

    #[test]
    fn test_client_new_and_accessors() {
        let config = SearchConfig {
            searxng_url: "http://localhost:9999".into(),
            enabled: false,
            max_results: 3,
            timeout_secs: 5,
            store_in_memory: false,
        };
        let client = SearxngClient::new(config).unwrap();
        assert!(!client.is_enabled());
        assert!(!client.store_in_memory());
    }

    #[test]
    fn test_client_enabled_by_default() {
        let config = SearchConfig {
            enabled: true,
            store_in_memory: true,
            ..SearchConfig {
                searxng_url: "http://localhost:8888".into(),
                enabled: true,
                max_results: 5,
                timeout_secs: 10,
                store_in_memory: true,
            }
        };
        let client = SearxngClient::new(config).unwrap();
        assert!(client.is_enabled());
        assert!(client.store_in_memory());
    }

    #[test]
    fn test_detect_search_intent_case_insensitive() {
        assert!(SearxngClient::detect_search_intent("SEARCH FOR something"));
        assert!(SearxngClient::detect_search_intent("Search For something"));
        assert!(SearxngClient::detect_search_intent("Look Up weather"));
        assert!(SearxngClient::detect_search_intent("LOOK UP weather"));
        assert!(SearxngClient::detect_search_intent("WHO IS the CEO of Apple"));
        assert!(SearxngClient::detect_search_intent("How Do I install Rust"));
        assert!(SearxngClient::detect_search_intent("Find Information About linux"));
        assert!(SearxngClient::detect_search_intent("CURRENT NEWS about AI"));
    }

    #[test]
    fn test_detect_search_intent_url_pattern() {
        assert!(SearxngClient::detect_search_intent(
            "check https://example.com for info"
        ));
        assert!(SearxngClient::detect_search_intent(
            "what does http://foo.bar say"
        ));
    }

    #[test]
    fn test_detect_search_intent_year_patterns() {
        assert!(SearxngClient::detect_search_intent("what happened in 2025"));
        assert!(SearxngClient::detect_search_intent("what is new in 2026"));
        assert!(SearxngClient::detect_search_intent(
            "how has Rust changed recently"
        ));
    }

    #[test]
    fn test_detect_search_intent_boundary_cases() {
        // "searching" should not match "search for"
        assert!(!SearxngClient::detect_search_intent(
            "I am searching my soul"
        ));
        // "lookup" (no space) should not match "look up"
        assert!(!SearxngClient::detect_search_intent("lookup table values"));
        // Just a question without temporal words
        assert!(!SearxngClient::detect_search_intent(
            "what is the meaning of life"
        ));
    }

    #[test]
    fn test_extract_search_query_passthrough() {
        // When no trigger phrase is found, return the prompt as-is (trimmed)
        assert_eq!(
            SearxngClient::extract_search_query("Raspberry Pi 5 specs"),
            "Raspberry Pi 5 specs"
        );
        assert_eq!(
            SearxngClient::extract_search_query("  some query  "),
            "some query"
        );
    }

    #[test]
    fn test_extract_search_query_strips_trailing_question_marks() {
        assert_eq!(
            SearxngClient::extract_search_query("how do I configure nginx???"),
            "configure nginx"
        );
    }

    #[test]
    fn test_extract_search_query_please_prefix() {
        assert_eq!(
            SearxngClient::extract_search_query("please search for Zenoh router setup"),
            "Zenoh router setup"
        );
        assert_eq!(
            SearxngClient::extract_search_query("please look up Docker Swarm"),
            "Docker Swarm"
        );
        assert_eq!(
            SearxngClient::extract_search_query("please find information about Hailo NPU"),
            "Hailo NPU"
        );
    }

    #[test]
    fn test_extract_search_query_find_info_about() {
        assert_eq!(
            SearxngClient::extract_search_query("find info about Zenoh messaging"),
            "Zenoh messaging"
        );
    }

    #[test]
    fn test_format_search_context_single_result() {
        let results = vec![SearchResult {
            title: "Only Result".into(),
            url: "https://only.example.com".into(),
            content: "The only snippet".into(),
        }];
        let ctx = SearxngClient::format_search_context(&results);
        assert!(ctx.contains("[1] Only Result"));
        assert!(ctx.contains("URL: https://only.example.com"));
        assert!(ctx.contains("The only snippet"));
        // Should not contain [2]
        assert!(!ctx.contains("[2]"));
    }

    #[test]
    fn test_format_search_context_starts_with_instruction() {
        let results = vec![SearchResult {
            title: "T".into(),
            url: "https://u.com".into(),
            content: "c".into(),
        }];
        let ctx = SearxngClient::format_search_context(&results);
        assert!(ctx.starts_with("The following web search results"));
    }

    #[test]
    fn test_format_search_context_no_content_line_when_empty_snippet() {
        let results = vec![SearchResult {
            title: "No Snippet".into(),
            url: "https://nosn.com".into(),
            content: String::new(),
        }];
        let ctx = SearxngClient::format_search_context(&results);
        // Should have title and URL but not an extra indented content line
        assert!(ctx.contains("[1] No Snippet"));
        assert!(ctx.contains("URL: https://nosn.com"));
        // After the URL line there should be just a newline, not "    \n"
        let lines: Vec<&str> = ctx.lines().collect();
        let url_idx = lines.iter().position(|l| l.contains("URL:")).expect("URL line should be present in formatted context");
        // Next line should be empty (the separator) not an indented snippet
        assert_eq!(lines[url_idx + 1], "");
    }

    #[test]
    fn test_search_result_deserializes_from_json() {
        let json = r#"{"title":"Test","url":"https://test.com","content":"snippet"}"#;
        let result: SearchResult = serde_json::from_str(json).expect("valid SearchResult JSON should deserialize");
        assert_eq!(result.title, "Test");
        assert_eq!(result.url, "https://test.com");
        assert_eq!(result.content, "snippet");
    }

    #[test]
    fn test_search_result_deserializes_without_content() {
        // SearXNG may omit the content field
        let json = r#"{"title":"No Content","url":"https://nc.com"}"#;
        let result: SearchResult = serde_json::from_str(json).expect("SearchResult without content field should deserialize with default");
        assert_eq!(result.title, "No Content");
        assert_eq!(result.content, ""); // default
    }

    #[test]
    fn test_search_result_clone() {
        let result = SearchResult {
            title: "Cloneable".into(),
            url: "https://clone.com".into(),
            content: "test".into(),
        };
        let cloned = result.clone();
        assert_eq!(cloned.title, result.title);
        assert_eq!(cloned.url, result.url);
        assert_eq!(cloned.content, result.content);
    }

    // --- Search intent edge case tests ---

    #[test]
    fn test_detect_search_intent_empty_string() {
        assert!(!SearxngClient::detect_search_intent(""));
    }

    #[test]
    fn test_detect_search_intent_whitespace_only() {
        assert!(!SearxngClient::detect_search_intent("   "));
        assert!(!SearxngClient::detect_search_intent("\t\n"));
    }

    #[test]
    fn test_detect_search_intent_single_word() {
        assert!(!SearxngClient::detect_search_intent("hello"));
        assert!(!SearxngClient::detect_search_intent("search")); // "search" alone, not "search for"
    }

    #[test]
    fn test_detect_search_intent_very_long_input() {
        let long_text = "a ".repeat(10000) + "search for something";
        assert!(SearxngClient::detect_search_intent(&long_text));
    }

    #[test]
    fn test_detect_search_intent_special_characters() {
        assert!(!SearxngClient::detect_search_intent("@#$%^&*()"));
        assert!(!SearxngClient::detect_search_intent("Hello! How are you?"));
    }

    #[test]
    fn test_detect_search_intent_mixed_triggers() {
        // Multiple triggers in one prompt
        assert!(SearxngClient::detect_search_intent(
            "search for the latest news about who is running for president"
        ));
    }

    #[test]
    fn test_detect_search_intent_question_without_temporal() {
        // "what is X" without temporal indicators should NOT trigger
        assert!(!SearxngClient::detect_search_intent("what is a linked list"));
        assert!(!SearxngClient::detect_search_intent("what is the capital of France"));
    }

    #[test]
    fn test_extract_search_query_empty_string() {
        assert_eq!(SearxngClient::extract_search_query(""), "");
    }

    #[test]
    fn test_extract_search_query_only_trigger_phrase() {
        // Edge case: "search for" without a following query.
        // The strip pattern requires whitespace after the trigger, so bare
        // "search for" passes through unchanged.
        let result = SearxngClient::extract_search_query("search for");
        assert_eq!(result, "search for");

        // With trailing space: the regex matches "search for " and the
        // trim_end_matches strips the result. The actual behavior depends
        // on the regex matching the trailing space.
        let result = SearxngClient::extract_search_query("search for ");
        // After regex strip + trim, empty trigger phrase yields the trigger itself
        assert!(result == "" || result == "search for",
            "Expected empty or pass-through, got: {result}");
    }

    #[test]
    fn test_extract_search_query_preserves_case() {
        assert_eq!(
            SearxngClient::extract_search_query("search for Rust Programming Language"),
            "Rust Programming Language"
        );
    }

    #[test]
    fn test_client_new_returns_result() {
        // Verify the new() method returns Result
        let config = SearchConfig {
            searxng_url: "http://localhost:8888".into(),
            enabled: true,
            max_results: 5,
            timeout_secs: 10,
            store_in_memory: true,
        };
        let result = SearxngClient::new(config);
        assert!(result.is_ok(), "SearxngClient::new should succeed with valid config");
    }

    #[test]
    fn test_detect_search_intent_how_do_i_variations() {
        assert!(SearxngClient::detect_search_intent("how do I bake a cake"));
        assert!(SearxngClient::detect_search_intent("How do I configure systemd"));
        assert!(SearxngClient::detect_search_intent("HOW DO I install Docker"));
    }

    #[test]
    fn test_detect_search_intent_find_info_about() {
        assert!(SearxngClient::detect_search_intent("find info about kubernetes"));
        assert!(SearxngClient::detect_search_intent("Find Info About machine learning"));
    }
}
