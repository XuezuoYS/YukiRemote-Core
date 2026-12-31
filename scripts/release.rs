use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };
pub const CARGO: &str = "../YukiRemote-Core/scripts/cargoBuild.py";
pub fn run(cmd: &mut Command) -> Result {
    println!("> {cmd:?}");
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{} 失败 ({status})", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}
pub fn linuxBuild(packages: &[&str]) -> Result {
    let mut cmd = Command::new(PYTHON);
    cmd.arg(CARGO);
    if cfg!(windows) {
        // 优先使用 PATH，兼容本地安装的 ziglang。
        if Command::new("zig").arg("version").output().is_err() {
            for local in [
                "target/linux-tools/ziglang",
                "../YukiRemote-Client/target/linux-tools/ziglang",
            ] {
                if Path::new(local).join("zig.exe").is_file() {
                    let paths = env::var_os("PATH").unwrap_or_default();
                    cmd.env(
                        "PATH",
                        env::join_paths(
                            std::iter::once(fs::canonicalize(local)?)
                                .chain(env::split_paths(&paths)),
                        )?,
                    );
                    break;
                }
            }
        }
        cmd.args(["zigbuild", "--target", "x86_64-unknown-linux-gnu.2.28"]);
        cmd.env(
            "CARGO_ZIGBUILD_CACHE_DIR",
            env::current_dir()?.join("target/zigbuild"),
        );
        cmd.env(
            "ZIG_GLOBAL_CACHE_DIR",
            env::current_dir()?.join("target/zig-cache"),
        );
    } else {
        cmd.args(["build", "--target", "x86_64-unknown-linux-gnu"]);
    }
    run(cmd.args(["--release", "--locked"]).args(packages))
}

#[derive(Default)]
pub struct Changes(Vec<(String, String, String)>);
impl Changes {
    pub fn replace(&mut self, path: &str, from: &str, to: &str) -> Result {
        let index = self.0.iter().position(|item| item.0 == path);
        let original = fs::read_to_string(path)?;
        let source = index.map(|i| &self.0[i].2).unwrap_or(&original);
        if source.matches(from).count() != 1 {
            return Err(format!("{path} 中无法唯一定位 {from}").into());
        }
        let next = source.replace(from, to);
        if let Some(i) = index {
            self.0[i].2 = next;
        } else {
            self.0.push((path.into(), original, next));
        }
        Ok(())
    }
    pub fn cargo(&mut self, old: &str, new: &str, packages: &[&str]) -> Result {
        let line = |v: &str| format!("version = \"{v}\"");
        self.replace("Cargo.toml", &line(old), &line(new))?;
        let lock = fs::read_to_string("Cargo.lock")?;
        let newline = if lock.contains("\r\n") { "\r\n" } else { "\n" };
        for name in packages {
            let entry = |v: &str| format!("name = \"{name}\"{newline}{}", line(v));
            self.replace("Cargo.lock", &entry(old), &entry(new))?;
        }
        Ok(())
    }
    pub fn publish(self, version: &str, build: impl FnOnce(&Path) -> Result) -> Result {
        let dest = PathBuf::from("dist/builds").join(version);
        println!("构建 {version} -> {}", dest.display());
        if env::args().any(|s| s == "--preview") {
            return Ok(());
        }
        if dest.try_exists()? {
            return Err("版本目录已存在".into());
        }
        fs::create_dir_all(dest.parent().unwrap())?;
        let stage = dest.with_file_name(format!(".pending-{version}-{}", std::process::id()));
        fs::create_dir(&stage)?;
        let result = (|| -> Result {
            for (path, old, new) in &self.0 {
                if fs::read_to_string(path)? != *old {
                    return Err(format!("{path} 已变更").into());
                }
                if old != new {
                    fs::write(path, new)?;
                }
            }
            build(&stage)?;
            fs::rename(&stage, &dest)?;
            Ok(())
        })();
        if result.is_err() {
            for (path, old, new) in &self.0 {
                if old != new && fs::read_to_string(path).is_ok_and(|s| s == *new) {
                    fs::write(path, old)?;
                }
            }
            eprintln!("构建失败，暂存目录 {}", stage.display());
        }
        result
    }
}

pub fn options(current: &str, build: u32, segments: usize) -> Result<Option<(String, String)>> {
    use std::io::Write;
    let platform = env::args().nth(1).ok_or("请使用 build.ps1")?;
    let requested = env::args().nth(2).ok_or("缺少版本参数")?;
    let interactive = requested == "--ask";
    if interactive {
        println!("当前版本 {current}+{}，本次构建号 +{build}", build - 1);
    }
    loop {
        let mut version = requested.clone();
        if interactive {
            print!("输入新版本号（{segments} 段，不含构建号），回车沿用 {current}，输入 q 取消：");
            io::stdout().flush()?;
            let mut input = String::new();
            if io::stdin().read_line(&mut input)? == 0 || input.trim().eq_ignore_ascii_case("q") {
                println!("已取消构建");
                return Ok(None);
            }
            version = input.trim().to_owned();
        }
        if version == "keep" || (interactive && version.is_empty()) {
            version = current.to_owned();
        }
        if version.split('.').count() == segments
            && version
                .split('.')
                .all(|n| n.parse::<u32>().is_ok_and(|v| v.to_string() == n))
        {
            return Ok(Some((platform, version)));
        }
        let message = format!("版本号需要 {segments} 段非负整数，例如 {current}");
        if !interactive {
            return Err(message.into());
        }
        println!("{message}");
    }
}
pub fn lock() -> io::Result<fs::File> {
    let file = fs::File::create("target/releaseBuild.lock")?;
    file.try_lock()
        .map_err(|_| io::Error::other("已有构建正在运行"))?;
    Ok(file)
}
