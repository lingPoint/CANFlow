//! Command line for opening a capture without a file dialog.
//!
//! ```text
//! canflow --blf a.blf --blf b.blf --dbc 0:engine.dbc --project car.canflow.json
//! ```

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub blf: Vec<PathBuf>,
    pub dbc: Vec<(u16, PathBuf)>,
    pub project: Option<PathBuf>,
    pub group: Option<PathBuf>,
}

pub fn parse<I>(args: I) -> Result<Launch, String>
where
    I: IntoIterator<Item = String>,
{
    let mut launch = Launch::default();
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => return Err(help()),
            "--version" | "-V" => return Err(version()),
            "--blf" => launch.blf.push(PathBuf::from(need(&mut args, "--blf")?)),
            "--project" => launch.project = Some(PathBuf::from(need(&mut args, "--project")?)),
            "--group" => launch.group = Some(PathBuf::from(need(&mut args, "--group")?)),
            "--dbc" => {
                let spec = need(&mut args, "--dbc")?;
                let (channel, path) = spec
                    .split_once(':')
                    .ok_or_else(|| format!("--dbc 需要 通道:路径，收到 {spec}"))?;
                let channel = channel
                    .parse::<u16>()
                    .map_err(|_| format!("DBC 通道不是整数：{channel}"))?;
                launch.dbc.push((channel, PathBuf::from(path)));
            }
            other if other.starts_with('-') => return Err(format!("未知参数 {other}\n{}", help())),
            other => launch.blf.push(PathBuf::from(other)),
        }
    }
    Ok(launch)
}

pub fn help() -> String {
    "canflow [--blf 文件.blf ...] [--dbc 通道:文件.dbc] [--project 工程.canflow.json] [--group 信号组.canflow-signals.json]\n\
     未给文件时窗口停在导入 BLF。多个 BLF 按首帧时间串联，时间重叠会被拒绝。"
        .into()
}

pub fn version() -> String {
    format!("canflow {}", env!("CARGO_PKG_VERSION"))
}

fn need<I>(args: &mut std::iter::Peekable<I>, flag: &str) -> Result<String, String>
where
    I: Iterator<Item = String>,
{
    args.next()
        .ok_or_else(|| format!("{flag} 缺少参数\n{}", help()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blf_dbc_and_project() {
        let launch = parse([
            "--blf".into(),
            "a.blf".into(),
            "b.blf".into(),
            "--dbc".into(),
            "1:bus.dbc".into(),
            "--project".into(),
            "car.canflow.json".into(),
        ])
        .unwrap();
        assert_eq!(launch.blf.len(), 2);
        assert_eq!(launch.dbc, vec![(1, "bus.dbc".into())]);
        assert_eq!(launch.project.unwrap(), PathBuf::from("car.canflow.json"));
    }

    #[test]
    fn version_flag_reports_package_version() {
        assert_eq!(parse(["--version".into()]).unwrap_err(), version());
        assert_eq!(version(), format!("canflow {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(env!("CARGO_PKG_VERSION"), "3.3.0");
    }
}
