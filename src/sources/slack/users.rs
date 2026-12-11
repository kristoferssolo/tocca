//! Display names from `users.info`.

use serde::Deserialize;

pub const METHOD: &str = "users.info";

/// Response of `users.info`.
#[derive(Debug, Deserialize)]
pub struct UserInfo {
    user: User,
}

#[derive(Debug, Deserialize)]
struct User {
    /// The handle, always present.
    name: String,
    real_name: Option<String>,
    #[serde(default)]
    profile: Profile,
}

/// Slack may leave a profile field out, set it to null, or leave it empty.
#[derive(Debug, Default, Deserialize)]
struct Profile {
    display_name: Option<String>,
    real_name: Option<String>,
}

impl UserInfo {
    /// The name Slack shows: the display name, else the full name, else the
    /// handle.
    pub fn display_name(self) -> String {
        let User {
            name,
            real_name,
            profile,
        } = self.user;
        [profile.display_name, profile.real_name, real_name]
            .into_iter()
            .flatten()
            .find(|candidate| !candidate.trim().is_empty())
            .unwrap_or(name)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    const USER_INFO: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/slack/users_info.json"
    ));

    #[test]
    fn the_display_name_is_preferred() {
        let info: UserInfo = serde_json::from_str(USER_INFO).unwrap();
        assert_eq!(info.display_name(), "ada");
    }

    #[rstest]
    #[case::empty_display_name(json!({ "display_name": "", "real_name": "Lin Moreau" }), "Lin Moreau")]
    #[case::null_display_name(json!({ "display_name": null, "real_name": "Lin Moreau" }), "Lin Moreau")]
    #[case::top_level_real_name(json!({}), "Lin M.")]
    fn missing_display_names_fall_back_to_the_real_name(
        #[case] profile: serde_json::Value,
        #[case] expected: &str,
    ) {
        let info: UserInfo = serde_json::from_value(json!({
            "ok": true,
            "user": { "id": "U0LIN", "name": "lin", "real_name": "Lin M.", "profile": profile },
        }))
        .unwrap();
        assert_eq!(info.display_name(), expected);
    }

    #[test]
    fn the_handle_is_the_last_resort() {
        let info: UserInfo = serde_json::from_value(json!({
            "ok": true,
            "user": { "id": "U0BOT", "name": "deploybot", "real_name": " " },
        }))
        .unwrap();
        assert_eq!(info.display_name(), "deploybot");
    }
}
