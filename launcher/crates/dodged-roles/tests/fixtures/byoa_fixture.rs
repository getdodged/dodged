//! Synthetic preparer for native AppContainer integration tests. No game assets.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        fs::{self, File},
        io::{Read, Seek},
        os::windows::io::FromRawHandle,
        path::Path,
    };

    let mut args = std::env::args_os().skip(1);
    assert_eq!(
        args.next().as_deref(),
        Some(std::ffi::OsStr::new("--dodged-context"))
    );
    let context_path = args.next().ok_or("missing context")?;
    let context: serde_json::Value = serde_json::from_slice(&fs::read(&context_path)?)?;
    // K1: the launcher no longer puts a profile/key file next to the game.
    assert!(!Path::new(&context_path)
        .with_file_name("sdk-session.json")
        .exists());
    assert_eq!(
        context["schema"].as_u64(),
        Some(1),
        "unsupported context ABI"
    );
    let handles: Vec<usize> = std::env::var("DODGED_INPUT_HANDLES")?
        .split(';')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    let input = context["inputs"]
        .as_array()
        .and_then(|v| v.first())
        .ok_or("missing input")?;
    let index = input["index"].as_u64().ok_or("missing input index")? as usize;
    let mut input =
        unsafe { File::from_raw_handle(*handles.get(index).ok_or("invalid input index")? as _) };
    input.rewind()?;
    let mut data = Vec::new();
    input.read_to_end(&mut data)?;
    let output = if let Some(output) = context["outputDir"].as_str() {
        Path::new(output)
    } else {
        let prepared = Path::new(
            context["preparedDir"]
                .as_str()
                .ok_or("missing preparedDir")?,
        );
        assert_eq!(
            fs::read(prepared.join("original.bin"))?,
            data,
            "prepared input differs"
        );
        assert_eq!(
            fs::read(prepared.join("fixture.txt"))?,
            b"prepared by own fixture\n",
            "prepared fixture note differs"
        );
        let save = Path::new(context["saveDir"].as_str().ok_or("missing saveDir")?);
        // A game's context.json is the typed one of protocol §7.2.
        let launch: dodged_sdk_proto::context::LaunchContext =
            serde_json::from_value(context.clone())?;
        fs::write(
            save.join("game.txt"),
            format!(
                "{} {} {} {}\n{:?}",
                launch.game.network,
                launch.game.game_key,
                launch.game.release_id,
                launch.game.manifest_hash,
                launch.permissions.flags()
            ),
        )?;
        ask_launcher(launch.sdk, launch.game.game_key.0, save)?;
        if let Some(server) = &launch.connect {
            fs::write(
                save.join("connect.txt"),
                format!("{}\n{}", server.address, server.fingerprint),
            )?;
        }
        save
    };
    fs::write(output.join("original.bin"), &data)?;
    fs::write(output.join("fixture.txt"), b"prepared by own fixture\n")?;
    if data.starts_with(b"fixture:hold\n") {
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    println!("BYOA_FIXTURE_OK");
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--hold")) {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
    Ok(())
}

/// The SDK over the inherited channel (docs/sdk-for-games.md): the game
/// checks that the channel names it, asks who the player is and takes a
/// ticket for a fixed test server; the test checks the signatures.
#[cfg(windows)]
fn ask_launcher(
    sdk: dodged_sdk_proto::context::Sdk,
    own_game_key: [u8; 32],
    save: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    use dodged_sdk_proto::{get_b, method, Client, Map, Persona, Value};
    use std::{fs::File, os::windows::io::FromRawHandle};
    let handle = |raw: u64| unsafe { File::from_raw_handle(raw as usize as _) };
    let mut client = Client::connect(handle(sdk.read), handle(sdk.write))?;
    // The self-check of policy §8: the channel names this game.
    let game_key = client.game_key().ok_or("Welcome without gameKey")?;
    assert_eq!(game_key, own_game_key, "the channel of another game");
    let hex: String = game_key.iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(save.join("welcome-game-key.txt"), hex)?;
    let persona = client
        .call(method::GET_PERSONA, Map::new())?
        .map_err(|code| format!("persona error {code}"))?;
    let persona = Persona::from_map(&persona).ok_or("bad persona")?;
    let ticket = client
        .call(
            method::GET_AUTH_TICKET,
            Map::from([(1, Value::B(vec![7; 32])), (2, Value::B(vec![13; 32]))]),
        )?
        .map_err(|code| format!("ticket error {code}"))?;
    std::fs::write(
        save.join("ticket.bin"),
        get_b(&ticket, 1).ok_or("no ticket")?,
    )?;
    std::fs::write(
        save.join("persona.txt"),
        format!(
            "{}
{}",
            persona.id, persona.name
        ),
    )?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    panic!("byoa_fixture requires the Windows AppContainer launcher");
}
