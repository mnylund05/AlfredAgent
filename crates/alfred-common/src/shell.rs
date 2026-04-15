/// Shell quoting utilities for safe command interpolation.
///
/// Provides a single canonical `shell_quote()` function used by both
/// `alfred-cli` and `alfred-workstation` to prevent shell injection.
/// Wrap a value in single quotes for safe shell interpolation.
///
/// In POSIX shells, single-quoted strings prevent all expansion. The only
/// character that must be escaped is the single quote itself, done by ending
/// the quoted region, inserting an escaped quote (`'\''`), and re-opening.
///
/// # Examples
///
/// ```
/// use alfred_common::shell::shell_quote;
/// assert_eq!(shell_quote("hello"), "'hello'");
/// assert_eq!(shell_quote("it's"), "'it'\\''s'");
/// ```
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shell_quote_plain() {
        assert_eq!(shell_quote("hello"), "'hello'");
    }

    #[test]
    fn test_shell_quote_with_single_quote() {
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn test_shell_quote_empty() {
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn test_shell_quote_preserves_special_chars() {
        // Double quotes, backticks, dollar signs are safe inside single quotes
        let input = r#"pass"word$`test`"#;
        assert_eq!(shell_quote(input), format!("'{input}'"));
    }

    #[test]
    fn test_shell_quote_multiple_single_quotes() {
        assert_eq!(shell_quote("''"), "''\\'''\\'''");
    }

    #[test]
    fn test_shell_quote_spaces() {
        assert_eq!(shell_quote("hello world"), "'hello world'");
    }

    #[test]
    fn test_shell_quote_semicolon() {
        assert_eq!(shell_quote("cmd; rm -rf /"), "'cmd; rm -rf /'");
    }
}
