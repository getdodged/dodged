//! Permission flags of a game (protocol §4 `permissions`, §7.1): the
//! independent flags `internet`, `lan` and `clipboard`. A missing flag is
//! `false`; an unknown flag is skipped, so it is never granted. An entry of
//! `requires` this client does not know, a flag name included, refuses the
//! manifest (`dodged-package`). How the flags map to the OS is the
//! client's policy: for this launcher, `dodged-roles::sandbox`.
use serde::{Deserialize, Serialize};

/// The flags of the registry (`spec/registry.json`, `permissions`).
pub const FLAGS: [&str; 3] = ["internet", "lan", "clipboard"];

/// The same value in the manifest and in `context.json` (§7.2): the flags
/// a launch was granted.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Eq, PartialEq)]
pub struct Permissions {
    #[serde(default)]
    pub internet: bool,
    #[serde(default)]
    pub lan: bool,
    #[serde(default)]
    pub clipboard: bool,
}

impl Permissions {
    /// Every flag set here is also set in `granted`: nothing new is asked.
    pub fn within(&self, granted: &Self) -> bool {
        (!self.internet || granted.internet)
            && (!self.lan || granted.lan)
            && (!self.clipboard || granted.clipboard)
    }

    /// The names of the set flags, in registry order.
    pub fn flags(&self) -> Vec<&'static str> {
        [self.internet, self.lan, self.clipboard]
            .into_iter()
            .zip(FLAGS)
            .filter_map(|(set, name)| set.then_some(name))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_flags_are_false_and_unknown_ones_are_not_granted() {
        let parse = |text: &str| serde_json::from_str::<Permissions>(text);
        assert_eq!(parse("{}").unwrap(), Permissions::default());
        let granted = parse(r#"{"lan":true,"camera":true,"internet":false}"#).unwrap();
        assert_eq!(
            granted,
            Permissions {
                lan: true,
                ..Permissions::default()
            }
        );
        assert_eq!(granted.flags(), ["lan"]);
        assert!(parse(r#"{"internet":1}"#).is_err(), "a flag is a bool");
        // context.json names every known flag, set or not.
        assert_eq!(
            serde_json::to_string(&granted).unwrap(),
            r#"{"internet":false,"lan":true,"clipboard":false}"#
        );
    }

    #[test]
    fn a_release_that_widens_rights_is_not_within_the_old_ones() {
        let all = Permissions {
            internet: true,
            lan: true,
            clipboard: true,
        };
        let internet = Permissions {
            internet: true,
            ..Permissions::default()
        };
        let none = Permissions::default();
        assert!(none.within(&none) && none.within(&internet) && internet.within(&all));
        assert!(internet.within(&internet));
        assert!(!internet.within(&none));
        assert!(!all.within(&internet));
        assert_eq!(all.flags(), FLAGS);
    }

    #[test]
    fn flags_are_the_registry_ones() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        let names: Vec<&str> = registry["permissions"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut expected = FLAGS.to_vec();
        expected.sort();
        let mut names = names;
        names.sort();
        assert_eq!(names, expected);
    }
}
