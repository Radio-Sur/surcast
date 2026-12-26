//! Tells listeners apart without keeping their addresses.

use jsonwebtoken::{Algorithm, EncodingKey};

/// Characters of a player's name that are looked at.
pub(super) const MAX_USER_AGENT: usize = 500;
const TAG: &str = "surcast/";
/// An unpadded base64url SHA-256.
const HASH_LENGTH: usize = 43;

pub(crate) struct ListenerKey(EncodingKey);

impl ListenerKey {
    pub fn new(secret: &str) -> Self {
        Self(EncodingKey::from_secret(secret.as_bytes()))
    }

    /// Identifies a listener without revealing the address: an HMAC-SHA256 of
    /// the address and the player.
    pub(super) fn hash(&self, address: &str, user_agent: &str) -> String {
        // Dual-stack sockets report IPv4 listeners as mapped IPv6 addresses.
        let address = address.strip_prefix("::ffff:").unwrap_or(address);
        jsonwebtoken::crypto::sign(format!("listener\n{address}\n{user_agent}").as_bytes(), &self.0, Algorithm::HS256)
            .expect("HMAC-SHA256 accepts keys of any length")
    }

    /// The `User-Agent` under which a listener of `/listen` is announced to
    /// Icecast: the player followed by the hash. All of them arrive from the
    /// address of the panel. Icecast 2.4 cannot be told the real one, and the
    /// player is the only thing of the request that it lists.
    pub fn tag(&self, address: &str, user_agent: &str) -> String {
        let user_agent: String = user_agent.chars().take(MAX_USER_AGENT).collect();
        let hash = self.hash(address, &user_agent);
        format!("{user_agent} {TAG}{hash}").trim_start().to_owned()
    }
}

/// Player and hash of a listener announced with [`ListenerKey::tag`].
pub(super) fn split_tag(user_agent: &str) -> Option<(&str, &str)> {
    let (player, tag) = user_agent.rsplit_once(' ').unwrap_or(("", user_agent));
    let hash = tag.strip_prefix(TAG)?;
    let valid = hash.len() == HASH_LENGTH && hash.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    valid.then_some((player, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_depends_on_address_player_and_secret_and_hides_the_address() {
        let (key, other) = (ListenerKey::new("one"), ListenerKey::new("two"));
        let hash = key.hash("192.0.2.7", "VLC");
        assert_eq!(hash, key.hash("::ffff:192.0.2.7", "VLC"));
        assert_ne!(hash, key.hash("192.0.2.8", "VLC"));
        assert_ne!(hash, key.hash("192.0.2.7", "Firefox"));
        assert_ne!(hash, other.hash("192.0.2.7", "VLC"));
        assert!(!hash.contains("192"));
    }

    #[test]
    fn a_tagged_listener_is_the_same_as_a_direct_one() {
        let key = ListenerKey::new("one");
        for player in ["VLC/3.0.20 LibVLC/3.0.20", ""] {
            let tagged = key.tag("192.0.2.7", player);
            assert_eq!(split_tag(&tagged), Some((player, key.hash("192.0.2.7", player).as_str())));
        }
        let long = key.tag("192.0.2.7", &"x".repeat(9000));
        assert!(long.len() < 1000, "Icecast 2.4 drops requests longer than 4 KiB");
        assert!(split_tag(&long).is_some());
        for foreign in ["VLC/3.0.20", "", "VLC surcast/1.0", &format!("VLC surcast/{}", "<".repeat(43))] {
            assert_eq!(split_tag(foreign), None);
        }
    }
}
