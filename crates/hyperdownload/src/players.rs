use std::path::PathBuf;
use std::sync::OnceLock;

use serde::Serialize;

fn which(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

fn env_path(var: &str, rest: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(|v| PathBuf::from(v).join(rest))
}

#[derive(Serialize, Clone)]
pub struct Player {
    pub id: &'static str,
    pub name: &'static str,
    #[serde(skip)]
    pub path: PathBuf,
}

pub fn players() -> &'static [Player] {
    static CACHE: OnceLock<Vec<Player>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let candidates: [(&str, &str, Vec<Option<PathBuf>>); 5] = [
            (
                "mpv",
                "mpv",
                vec![
                    which("mpv.exe"),
                    env_path("ProgramFiles", "mpv\\mpv.exe"),
                    env_path("LOCALAPPDATA", "Programs\\mpv\\mpv.exe"),
                    env_path("USERPROFILE", "scoop\\apps\\mpv\\current\\mpv.exe"),
                ],
            ),
            (
                "vlc",
                "VLC",
                vec![
                    which("vlc.exe"),
                    env_path("ProgramFiles", "VideoLAN\\VLC\\vlc.exe"),
                    env_path("ProgramFiles(x86)", "VideoLAN\\VLC\\vlc.exe"),
                ],
            ),
            (
                "mpc-hc",
                "MPC-HC",
                vec![
                    which("mpc-hc64.exe"),
                    which("mpc-hc.exe"),
                    env_path("ProgramFiles", "MPC-HC\\mpc-hc64.exe"),
                    env_path("ProgramFiles(x86)", "K-Lite Codec Pack\\MPC-HC64\\mpc-hc64.exe"),
                ],
            ),
            (
                "mpc-be",
                "MPC-BE",
                vec![which("mpc-be64.exe"), which("mpc-be.exe"), env_path("ProgramFiles", "MPC-BE x64\\mpc-be64.exe")],
            ),
            (
                "potplayer",
                "PotPlayer",
                vec![
                    which("PotPlayerMini64.exe"),
                    which("PotPlayerMini.exe"),
                    env_path("ProgramFiles", "DAUM\\PotPlayer\\PotPlayerMini64.exe"),
                    env_path("ProgramFiles", "PotPlayer\\PotPlayerMini64.exe"),
                ],
            ),
        ];
        candidates
            .into_iter()
            .filter_map(|(id, name, paths)| {
                let path = paths.into_iter().flatten().find(|p| p.is_file())?;
                Some(Player { id, name, path })
            })
            .collect()
    })
}

pub fn launch_player(
    player_id: &str,
    url: &str,
    title: &str,
    sub_url: Option<&str>,
    passthrough: bool,
) -> anyhow::Result<()> {
    let p = players()
        .iter()
        .find(|p| p.id == player_id)
        .ok_or_else(|| anyhow::anyhow!(hd_i18n::tr("Player not found")))?;
    command(p, url, title, sub_url, passthrough).spawn()?;
    Ok(())
}

fn command(p: &Player, url: &str, title: &str, sub_url: Option<&str>, passthrough: bool) -> std::process::Command {
    let mut cmd = std::process::Command::new(&p.path);
    match p.id {
        "mpv" => {
            cmd.arg(format!("--force-media-title={title}"))
                .arg("--vo=gpu-next")
                .arg("--target-colorspace-hint=yes")
                .arg("--cache=yes")
                .arg("--demuxer-max-bytes=512MiB");
            if passthrough {
                cmd.arg("--audio-spdif=ac3,eac3,dts,dts-hd,truehd").arg("--audio-exclusive=yes");
            }
            if let Some(s) = sub_url {
                cmd.arg(format!("--sub-file={s}"));
            }
        }
        "vlc" => {
            cmd.arg(format!("--meta-title={title}"));
        }
        _ => {}
    }
    cmd.arg(url);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(id: &'static str, sub: Option<&str>, pass: bool) -> Vec<String> {
        let p = Player { id, name: id, path: id.into() };
        command(&p, "http://local/film", "One & Two", sub, pass)
            .get_args().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn mpv_passes_the_subtitle_and_bitstream_only_when_requested() {
        let a = args("mpv", Some("http://local/sub?token=x"), true);
        assert_eq!(a, ["--force-media-title=One & Two", "--vo=gpu-next", "--target-colorspace-hint=yes",
            "--cache=yes", "--demuxer-max-bytes=512MiB", "--audio-spdif=ac3,eac3,dts,dts-hd,truehd",
            "--audio-exclusive=yes", "--sub-file=http://local/sub?token=x", "http://local/film"]);
        assert_eq!(args("mpv", None, false).len(), 6);
    }

    #[test]
    fn vlc_title_is_one_argument() {
        assert_eq!(args("vlc", None, true), ["--meta-title=One & Two", "http://local/film"]);
    }
}
