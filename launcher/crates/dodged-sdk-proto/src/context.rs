//! `context.json` (protocol §7.2, schema 1): what the launcher tells the
//! process it starts, as a read-only file named by `--dodged-context`.
//! [`LaunchContext`] is the game's; [`PrepareContext`] is the preparer's
//! (`byoa/1`, prepare ABI 1). The launcher must give `schema`, `game`,
//! `permissions`, `saveDir` and `sdk`; a game skips unknown fields. One
//! thing has one name here and everywhere (the table of protocol §7.2).
//! Samples: `store/spec/vectors/sdk/context.json`.
use crate::ids::GameKey;
use crate::permissions::Permissions;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SCHEMA: u32 = 1;

/// The launch context of a game.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LaunchContext {
    pub schema: u32,
    pub game: Game,
    /// The flags this launch was granted.
    pub permissions: Permissions,
    /// Original files (`byoa/1`), in the order of `DODGED_INPUT_HANDLES`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Input>,
    /// Read-only data the preparer made from the originals (`byoa/1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepared_dir: Option<PathBuf>,
    /// Installed `files/` directories of records named in `payload.uses`
    /// (`deps/1`), mounted read-only (`Access::Data`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deps: Vec<MountedDep>,
    pub save_dir: PathBuf,
    /// The SDK channel (§7.3): every launch has one.
    pub sdk: Sdk,
    /// The server chosen in the server browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<Connect>,
}

/// Which game and release runs.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Game {
    /// `network: int32` of the family (§2): −239 mainnet, −3 testnet.
    pub network: i32,
    /// The game: 64 lowercase hex digits (the 32 bytes of `Welcome`).
    pub game_key: GameKey,
    pub release_id: u32,
    /// The root of the release, 64 lowercase hex digits.
    pub manifest_hash: String,
}

/// The game's ends of the SDK channel: inherited pipe handles. The version
/// of the channel is not here: `Hello` and `Welcome` carry it.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Sdk {
    /// The game reads the launcher's frames here...
    pub read: u64,
    /// ...and writes its own frames here.
    pub write: u64,
}

/// The server a launch joins.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Connect {
    /// The game socket, `ip:port`.
    pub address: String,
    /// The fingerprint of the server key (§9), 64 lowercase hex digits: the
    /// game checks the server's hello against it before it asks for a ticket.
    pub fingerprint: String,
}

/// One original file passed as a read-only handle (`byoa/1`).
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    /// Position of its handle in `DODGED_INPUT_HANDLES`.
    pub index: u32,
    pub source_id: String,
    /// Path inside the original installation, as the declaration names it.
    pub path: String,
    pub size: u64,
    /// BLAKE3 of the file, 64 hex digits.
    pub blake3: String,
}

/// One installed dependency mounted read-only (`deps/1`).
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountedDep {
    pub game_key: GameKey,
    pub dir: PathBuf,
}

/// The context of a preparer (`byoa/1`, prepare ABI 1): the originals and
/// the directory to write the declared outputs into.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PrepareContext {
    pub schema: u32,
    pub inputs: Vec<Input>,
    pub output_dir: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples() -> serde_json::Value {
        let input = Input {
            index: 0,
            source_id: "orig".into(),
            path: "Addons/worlds.pbo".into(),
            size: 1234,
            blake3: "ab".repeat(32),
        };
        let game = Game {
            network: crate::ids::TESTNET,
            game_key: GameKey([0x50; 32]),
            release_id: 7,
            manifest_hash: "cd".repeat(32),
        };
        let launch = LaunchContext {
            schema: SCHEMA,
            game: game.clone(),
            permissions: Permissions {
                internet: true,
                ..Permissions::default()
            },
            inputs: vec![input.clone()],
            prepared_dir: Some(r"C:\DODGED\local-games\prepared\data".into()),
            deps: vec![MountedDep {
                game_key: GameKey([0x60; 32]),
                dir: r"C:\DODGED\common\base\releases\aaaa\files".into(),
            }],
            save_dir: r"C:\Users\Player\Documents\DODGED\saves\game".into(),
            sdk: Sdk {
                read: 1234,
                write: 1240,
            },
            connect: Some(Connect {
                address: "203.0.113.5:2302".into(),
                fingerprint: "07".repeat(32),
            }),
        };
        let minimal = LaunchContext {
            schema: SCHEMA,
            game,
            permissions: Permissions::default(),
            inputs: Vec::new(),
            prepared_dir: None,
            deps: Vec::new(),
            save_dir: r"C:\Users\Player\Documents\DODGED\saves\game".into(),
            sdk: Sdk {
                read: 1234,
                write: 1240,
            },
            connect: None,
        };
        let prepare = PrepareContext {
            schema: SCHEMA,
            inputs: vec![input],
            output_dir: r"C:\DODGED\local-games\work\prepare-1\data".into(),
        };
        serde_json::json!({
            "spec": "docs/open-protocol-v1.md §7.2; prepare: docs/byoa-and-native-games.md §2",
            "launch": launch,
            "minimal": minimal,
            "prepare": prepare,
        })
    }

    /// The samples a game (or another launcher) can check itself against.
    /// `DODGED_WRITE_VECTORS=1` rewrites the file.
    #[test]
    fn shared_samples() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../spec/vectors/sdk/context.json"
        );
        let expected = samples();
        if std::env::var_os("DODGED_WRITE_VECTORS").is_some() {
            let text = serde_json::to_string_pretty(&expected).unwrap() + "\n";
            std::fs::write(file, text).unwrap();
        }
        let actual: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        assert_eq!(actual, expected, "regenerate with DODGED_WRITE_VECTORS=1");
        for (name, value) in [
            ("launch", &actual["launch"]),
            ("minimal", &actual["minimal"]),
        ] {
            let context: LaunchContext = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(serde_json::to_value(&context).unwrap(), *value, "{name}");
            for field in ["schema", "game", "permissions", "saveDir", "sdk"] {
                assert!(value.get(field).is_some(), "{name} must give {field}");
            }
        }
        let prepare: PrepareContext = serde_json::from_value(actual["prepare"].clone()).unwrap();
        assert_eq!(prepare.inputs.len(), 1);
    }

    #[test]
    fn a_game_skips_unknown_fields() {
        let mut value = samples()["minimal"].clone();
        value["futureField"] = serde_json::json!({"kept": [1, 2]});
        value["game"]["futureField"] = true.into();
        value["sdk"]["futureField"] = 1.into();
        let context: LaunchContext = serde_json::from_value(value).unwrap();
        assert_eq!(context.permissions, Permissions::default());
        assert_eq!(context.game.release_id, 7);
        assert!(context.connect.is_none());
    }

    /// One name and one encoding per thing: no earlier name is written.
    #[test]
    fn the_context_uses_the_names_of_the_protocol() {
        let text = serde_json::to_string(&samples()["launch"]).unwrap();
        for gone in [
            "gameSale",
            "\"manifest\"",
            "broker",
            "abi",
            "connectServer",
            "0:50",
        ] {
            assert!(!text.contains(gone), "{gone}");
        }
        for name in [
            "gameKey",
            "manifestHash",
            "\"sdk\"",
            "\"connect\"",
            "fingerprint",
        ] {
            assert!(text.contains(name), "{name}");
        }
    }

    #[test]
    fn schema_is_the_registry_one() {
        let registry: serde_json::Value =
            serde_json::from_str(include_str!("../../../../spec/registry.json")).unwrap();
        assert_eq!(registry["contextSchema"], SCHEMA);
    }
}
