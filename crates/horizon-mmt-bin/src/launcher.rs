//! Start a native game process with only supported options. Never forward JVM
//! flags, the classpath or the launcher's credential on the child command line.
use horizon_mmt_host::launch::LaunchInspection;
use std::fs;
use std::io::{self, Write};
use std::process::{Command, Stdio};

pub(super) fn run(plan: &LaunchInspection, args: &[String]) -> io::Result<i32> {
    let value = |flag: &str| {
        args.windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].as_str())
    };
    let instance = &plan.instance;
    let player = plan.cache_root.join("player");
    fs::create_dir_all(&player)?;
    for file in ["options.txt", "servers.dat", "command_history.txt"] {
        let source = instance.game_dir.join(file);
        let dest = player.join(file);
        if source.is_file() && !dest.try_exists()? {
            let mut input = fs::File::open(source)?;
            let mut output = fs::File::create_new(dest)?;
            io::copy(&mut input, &mut output)?;
        }
    }
    let mut game = Command::new(std::env::current_exe()?);
    game.args(&plan.horizon_args)
        .arg("--player-dir")
        .arg(player);
    for flag in [
        "--resources",
        "--width",
        "--height",
        "--quickPlayMultiplayer",
        "--quickPlaySingleplayer",
        "--control-socket",
    ] {
        if let Some(v) = value(flag) {
            game.arg(flag).arg(v);
        }
    }
    for flag in ["--offscreen", "--fullscreen", "--control"] {
        if args.iter().any(|arg| arg == flag) {
            game.arg(flag);
        }
    }
    let session = match value("--accessToken") {
        None | Some("" | "0") => None,
        Some(token) => {
            let (Some(name), Some(uuid)) = (&instance.username, value("--uuid")) else {
                return Err(io::Error::other("signed-in launch needs username and UUID"));
            };
            let mut session = serde_json::json!({
                "name": name, "uuid": uuid, "access_token": token, "user_type": "msa"
            });
            if let Some(xuid) = value("--xuid") {
                session["xuid"] = xuid.into();
            }
            game.arg("--session-stdin").stdin(Stdio::piped());
            Some(session)
        }
    };
    let mut child = game.spawn()?;
    if let Some(session) = session {
        let mut pipe = child.stdin.take().expect("piped session input");
        if let Err(error) = pipe.write_all(session.to_string().as_bytes()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    }
    Ok(child.wait()?.code().unwrap_or(1))
}
