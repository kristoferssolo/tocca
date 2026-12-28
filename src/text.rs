//! Small text helpers shared by the server and the UI.

/// `text` with its first letter in upper case
pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
