use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::time::Duration;

const PACKAGE_ROOT: &str = "pr-desk-rs";
#[cfg(windows)]
const MAIN_EXECUTABLE: &str = "pr-desk-rs.exe";
#[cfg(not(windows))]
const MAIN_EXECUTABLE: &str = "pr-desk-rs";
#[cfg(windows)]
const OCR_EXECUTABLE: &str = "bin/ocr.exe";
#[cfg(not(windows))]
const OCR_EXECUTABLE: &str = "bin/ocr";
const WEB_INDEX: &str = "webui/index.html";
const README: &str = "README.md";
const LICENSE: &str = "LICENSE";
const APPLY_UPDATE_ARG: &str = "--apply-update";

#[derive(Clone, Debug)]
pub struct PreparedUpdate {
    pub staging_dir: PathBuf,
    pub package_dir: PathBuf,
    pub install_dir: PathBuf,
}

pub fn prepare_update(archive_path: impl AsRef<Path>) -> io::Result<PreparedUpdate> {
    let exe = std::env::current_exe()?;
    let install_dir = exe
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "当前程序路径没有父目录"))?;
    prepare_update_in(archive_path.as_ref(), install_dir)
}

pub fn launch_update_helper(prepared: &PreparedUpdate) -> io::Result<()> {
    let result = launch_update_helper_inner(prepared);
    if let Err(error) = result {
        return Err(match remove_dir_if_exists(&prepared.staging_dir) {
            Ok(()) => error,
            Err(cleanup_error) => io::Error::new(
                error.kind(),
                format!(
                    "启动更新 helper 失败：{error}；清理暂存目录 {} 失败：{cleanup_error}",
                    prepared.staging_dir.display()
                ),
            ),
        });
    }
    Ok(())
}

fn launch_update_helper_inner(prepared: &PreparedUpdate) -> io::Result<()> {
    let current_exe = std::env::current_exe()?;
    let cwd = std::env::current_dir()?;
    let helper_dir = tempfile::Builder::new()
        .prefix("pr-desk-rs-update-helper-")
        .tempdir()?;
    let helper_name = current_exe
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "当前程序路径没有文件名"))?;
    let helper_exe = helper_dir.path().join(helper_name);
    fs::copy(&current_exe, &helper_exe)?;

    helper_command(&helper_exe, helper_dir.path(), prepared, &cwd).spawn()?;
    let _ = helper_dir.keep();
    Ok(())
}

fn helper_command(
    helper_exe: &Path,
    helper_dir: &Path,
    prepared: &PreparedUpdate,
    cwd: &Path,
) -> Command {
    let mut command = Command::new(helper_exe);
    command
        .arg(APPLY_UPDATE_ARG)
        .arg("--parent-pid")
        .arg(std::process::id().to_string())
        .arg("--install-dir")
        .arg(&prepared.install_dir)
        .arg("--staging-dir")
        .arg(&prepared.staging_dir)
        .arg("--cwd")
        .arg(cwd)
        .arg("--")
        .args(std::env::args_os().skip(1))
        .current_dir(helper_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

pub fn run_update_helper_from_env() -> io::Result<bool> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new(APPLY_UPDATE_ARG)) {
        return Ok(false);
    }
    let options = parse_helper_args(args)?;
    if let Err(error) = wait_for_parent(options.parent_pid) {
        let _ = remove_dir_if_exists(&options.staging_dir);
        return Err(error);
    }
    let applied = AppliedUpdate::apply(&options.staging_dir, &options.install_dir)?;
    restart_with(
        applied,
        || spawn_app(&options.install_dir, &options.cwd, &options.original_args),
        || spawn_app(&options.install_dir, &options.cwd, &options.original_args),
    )?;
    Ok(true)
}

fn app_command(install_dir: &Path, cwd: &Path, original_args: &[OsString]) -> Command {
    let mut command = Command::new(install_dir.join(MAIN_EXECUTABLE));
    command
        .args(original_args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn spawn_app(install_dir: &Path, cwd: &Path, original_args: &[OsString]) -> io::Result<()> {
    app_command(install_dir, cwd, original_args)
        .spawn()
        .map(|_| ())
}

fn restart_with(
    applied: AppliedUpdate,
    spawn_new: impl FnOnce() -> io::Result<()>,
    spawn_old: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    match spawn_new() {
        Ok(()) => {
            applied.finish();
            Ok(())
        }
        Err(spawn_error) => {
            let rollback_error = applied.rollback().err();
            let restart_error = spawn_old().err();
            let mut message = format!("启动新程序失败：{spawn_error}");
            match rollback_error {
                Some(error) => message.push_str(&format!("；回滚也未完成：{error}")),
                None => message.push_str("；已回滚到旧版本"),
            }
            match restart_error {
                Some(error) => message.push_str(&format!("；重启旧程序失败：{error}")),
                None => message.push_str("；已尝试重启旧程序"),
            }
            Err(io::Error::new(spawn_error.kind(), message))
        }
    }
}

struct HelperOptions {
    parent_pid: u32,
    install_dir: PathBuf,
    staging_dir: PathBuf,
    cwd: PathBuf,
    original_args: Vec<OsString>,
}

fn parse_helper_args(args: impl Iterator<Item = OsString>) -> io::Result<HelperOptions> {
    let mut parent_pid = None;
    let mut install_dir = None;
    let mut staging_dir = None;
    let mut cwd = None;
    let mut args = args.peekable();
    let original_args = loop {
        let Some(arg) = args.next() else {
            return Err(invalid_input("helper 参数缺少 -- 分隔符"));
        };
        if arg == "--" {
            break args.collect();
        }
        let mut value = |name: &str| {
            args.next()
                .ok_or_else(|| invalid_input(&format!("helper 参数 {name} 缺少值")))
        };
        match arg.to_str() {
            Some("--parent-pid") => {
                let value = value("--parent-pid")?;
                let value = value
                    .to_str()
                    .and_then(|value| value.parse().ok())
                    .ok_or_else(|| invalid_input("helper 父 PID 无效"))?;
                set_once(&mut parent_pid, value, "--parent-pid")?;
            }
            Some("--install-dir") => {
                set_once(
                    &mut install_dir,
                    PathBuf::from(value("--install-dir")?),
                    "--install-dir",
                )?;
            }
            Some("--staging-dir") => {
                set_once(
                    &mut staging_dir,
                    PathBuf::from(value("--staging-dir")?),
                    "--staging-dir",
                )?;
            }
            Some("--cwd") => {
                set_once(&mut cwd, PathBuf::from(value("--cwd")?), "--cwd")?;
            }
            _ => return Err(invalid_input("未知 helper 参数")),
        }
    };
    Ok(HelperOptions {
        parent_pid: parent_pid.ok_or_else(|| invalid_input("缺少 --parent-pid"))?,
        install_dir: install_dir.ok_or_else(|| invalid_input("缺少 --install-dir"))?,
        staging_dir: staging_dir.ok_or_else(|| invalid_input("缺少 --staging-dir"))?,
        cwd: cwd.ok_or_else(|| invalid_input("缺少 --cwd"))?,
        original_args,
    })
}

fn set_once<T>(slot: &mut Option<T>, value: T, name: &str) -> io::Result<()> {
    if slot.is_some() {
        return Err(invalid_input(&format!("helper 参数 {name} 重复")));
    }
    *slot = Some(value);
    Ok(())
}

fn prepare_update_in(archive_path: &Path, install_dir: &Path) -> io::Result<PreparedUpdate> {
    fs::create_dir_all(install_dir)?;
    let staging = tempfile::Builder::new()
        .prefix(".pr-desk-rs-update-")
        .tempdir_in(install_dir)?;
    let package_dir = staging.path().join(PACKAGE_ROOT);
    fs::create_dir(&package_dir)?;
    extract_archive(archive_path, staging.path())?;
    validate_required_files(&package_dir)?;
    let staging_dir = staging.keep();
    Ok(PreparedUpdate {
        staging_dir,
        package_dir,
        install_dir: install_dir.to_path_buf(),
    })
}

#[cfg(windows)]
fn extract_archive(archive_path: &Path, staging_dir: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let mut seen = HashSet::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let relative = archive_relative_path(entry.name())?;
        let Some(relative) = relative else { continue };
        if !seen.insert(relative.clone()) {
            return Err(invalid_data("归档包含重复路径"));
        }
        let mode = entry.unix_mode().unwrap_or(0);
        let file_type = mode & 0o170000;
        if file_type == 0o120000 {
            return Err(invalid_data("归档包含符号链接"));
        }
        if file_type != 0 && file_type != 0o100000 && file_type != 0o040000 {
            return Err(invalid_data("归档包含不支持的文件类型"));
        }
        let output = staging_dir.join(PACKAGE_ROOT).join(&relative);
        if entry.is_dir() || file_type == 0o040000 {
            fs::create_dir_all(output)?;
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(output)?;
        io::copy(&mut entry, &mut file)?;
        file.flush()?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn extract_archive(archive_path: &Path, staging_dir: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut seen = HashSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let path = path
            .to_str()
            .ok_or_else(|| invalid_data("归档路径不是有效 UTF-8"))?;
        let relative = archive_relative_path(path)?;
        let Some(relative) = relative else {
            if entry.header().entry_type().is_dir() {
                continue;
            }
            return Err(invalid_data("归档顶层只能是 pr-desk-rs 目录"));
        };
        if !seen.insert(relative.clone()) {
            return Err(invalid_data("归档包含重复路径"));
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            return Err(invalid_data("归档包含链接"));
        }
        if !entry_type.is_file() && !entry_type.is_dir() {
            return Err(invalid_data("归档包含不支持的文件类型"));
        }
        let output = staging_dir.join(PACKAGE_ROOT).join(&relative);
        if entry_type.is_dir() {
            fs::create_dir_all(output)?;
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = File::create_new(&output)?;
        io::copy(&mut entry, &mut file)?;
        file.flush()?;
        set_unix_mode(&output, entry.header().mode()?)?;
    }
    Ok(())
}

fn archive_relative_path(name: &str) -> io::Result<Option<PathBuf>> {
    if name.is_empty()
        || name.starts_with('/')
        || name.starts_with('\\')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(invalid_data("归档包含绝对或非法路径"));
    }
    let directory = name.ends_with('/');
    let components = name.split('/').collect::<Vec<_>>();
    let mut relative = PathBuf::new();
    for (index, component) in components.iter().enumerate() {
        if component.is_empty() && directory && index + 1 == components.len() {
            continue;
        }
        if component.is_empty()
            || *component == "."
            || *component == ".."
            || component.contains(':')
        {
            return Err(invalid_data("归档包含穿越或非法路径"));
        }
        if index == 0 {
            if *component != PACKAGE_ROOT {
                return Err(invalid_data("归档顶层只能是 pr-desk-rs 目录"));
            }
        } else {
            relative.push(component);
        }
    }
    Ok((!relative.as_os_str().is_empty()).then_some(relative))
}

fn validate_required_files(package_dir: &Path) -> io::Result<()> {
    for relative in managed_files() {
        let path = package_dir.join(relative);
        if !path.is_file() {
            return Err(invalid_data(&format!(
                "更新包缺少必需文件 {}",
                relative.display()
            )));
        }
    }
    Ok(())
}

fn managed_files() -> [&'static Path; 5] {
    [
        Path::new(MAIN_EXECUTABLE),
        Path::new(WEB_INDEX),
        Path::new(OCR_EXECUTABLE),
        Path::new(README),
        Path::new(LICENSE),
    ]
}

fn managed_roots() -> [&'static Path; 5] {
    [
        Path::new(MAIN_EXECUTABLE),
        Path::new("webui"),
        Path::new(OCR_EXECUTABLE),
        Path::new(README),
        Path::new(LICENSE),
    ]
}

#[cfg(test)]
pub fn apply_staged_update(staging_dir: &Path, install_dir: &Path) -> io::Result<()> {
    let applied = AppliedUpdate::apply(staging_dir, install_dir)?;
    applied.finish();
    Ok(())
}

struct AppliedUpdate {
    staging_dir: PathBuf,
    package_dir: PathBuf,
    install_dir: PathBuf,
    backup: tempfile::TempDir,
    records: Vec<Replacement<'static>>,
}

impl AppliedUpdate {
    fn apply(staging_dir: &Path, install_dir: &Path) -> io::Result<Self> {
        let package_dir = staging_dir.join(PACKAGE_ROOT);
        let validation = (|| {
            validate_required_files(&package_dir)?;
            if !package_dir.join("webui").is_dir() {
                return Err(invalid_data("更新包缺少 webui 目录"));
            }
            Ok(())
        })();
        if let Err(error) = validation {
            let _ = remove_dir_if_exists(staging_dir);
            return Err(error);
        }
        let backup = match tempfile::Builder::new()
            .prefix(".pr-desk-rs-backup-")
            .tempdir_in(install_dir)
        {
            Ok(backup) => backup,
            Err(error) => {
                let _ = remove_dir_if_exists(staging_dir);
                return Err(error);
            }
        };
        let mut applied = Self {
            staging_dir: staging_dir.to_path_buf(),
            package_dir,
            install_dir: install_dir.to_path_buf(),
            backup,
            records: Vec::new(),
        };

        for relative in managed_roots() {
            let source = applied.package_dir.join(relative);
            let destination = applied.install_dir.join(relative);
            let saved = applied.backup.path().join(relative);
            let mut record = Replacement {
                relative,
                old_moved: false,
                new_installed: false,
            };
            let result = (|| {
                if path_exists(&destination)? {
                    if let Some(parent) = saved.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::rename(&destination, &saved)?;
                    record.old_moved = true;
                }
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(&source, &destination)?;
                record.new_installed = true;
                Ok(())
            })();
            applied.records.push(record);
            if let Err(error) = result {
                return match applied.rollback() {
                    Ok(()) => Err(error),
                    Err(rollback_error) => Err(io::Error::new(
                        error.kind(),
                        format!("安装失败：{error}；回滚也未完成：{rollback_error}"),
                    )),
                };
            }
        }

        Ok(applied)
    }

    fn finish(self) {
        let Self {
            staging_dir,
            backup,
            ..
        } = self;
        drop(backup);
        let _ = remove_dir_if_exists(&staging_dir);
    }

    fn rollback(self) -> Result<(), String> {
        let errors = rollback(
            &self.package_dir,
            &self.install_dir,
            self.backup.path(),
            &self.records,
        );
        if errors.is_empty() {
            let _ = remove_dir_if_exists(&self.staging_dir);
            return Ok(());
        }
        let backup_path = self.backup.keep();
        Err(format!(
            "{}；备份保留在 {}，暂存目录保留在 {}",
            errors.join("；"),
            backup_path.display(),
            self.staging_dir.display()
        ))
    }
}

struct Replacement<'a> {
    relative: &'a Path,
    old_moved: bool,
    new_installed: bool,
}

fn rollback(
    package_dir: &Path,
    install_dir: &Path,
    backup_dir: &Path,
    records: &[Replacement<'_>],
) -> Vec<String> {
    let mut errors = Vec::new();
    for record in records.iter().rev() {
        let source = package_dir.join(record.relative);
        let destination = install_dir.join(record.relative);
        let saved = backup_dir.join(record.relative);
        if record.new_installed {
            if let Err(error) = fs::rename(&destination, &source) {
                errors.push(format!(
                    "恢复新文件 {} 失败：{error}",
                    record.relative.display()
                ));
            }
        }
        if record.old_moved {
            if let Err(error) = fs::rename(&saved, &destination) {
                errors.push(format!(
                    "恢复旧文件 {} 失败：{error}",
                    record.relative.display()
                ));
            }
        }
    }
    errors
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn remove_dir_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn set_unix_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
}

#[cfg(windows)]
fn wait_for_parent(parent_pid: u32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_FAILED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{INFINITE, OpenProcess, WaitForSingleObject};
    const SYNCHRONIZE: u32 = 0x0010_0000;
    if parent_pid == 0 {
        return Err(invalid_input("helper 父 PID 不能为 0"));
    }
    unsafe {
        let process = OpenProcess(SYNCHRONIZE, 0, parent_pid);
        if process.is_null() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(87) {
                return Ok(());
            }
            return Err(error);
        }
        let result = WaitForSingleObject(process, INFINITE);
        let wait_error = (result == WAIT_FAILED).then(io::Error::last_os_error);
        CloseHandle(process);
        if let Some(error) = wait_error {
            return Err(error);
        }
        if result != WAIT_OBJECT_0 {
            return Err(io::Error::other("等待父进程退出时返回未知状态"));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn wait_for_parent(parent_pid: u32) -> io::Result<()> {
    let parent_pid = libc::pid_t::try_from(parent_pid)
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(|| invalid_input("helper 父 PID 无效"))?;
    loop {
        let result = unsafe { libc::kill(parent_pid, 0) };
        if result == 0 {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if process_is_zombie(parent_pid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        if error.raw_os_error() == Some(libc::EPERM) {
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if process_is_zombie(parent_pid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        return Err(error);
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn process_is_zombie(pid: libc::pid_t) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| proc_stat_is_zombie(&stat))
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn proc_stat_is_zombie(stat: &str) -> bool {
    stat.rsplit_once(") ")
        .is_some_and(|(_, fields)| fields.as_bytes().first() == Some(&b'Z'))
}

fn invalid_input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _root: tempfile::TempDir,
        install_dir: PathBuf,
        archive_path: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let install_dir = root.path().join("portable");
            fs::create_dir(&install_dir).unwrap();
            let archive_path = root.path().join(if cfg!(windows) {
                "update.zip"
            } else {
                "update.tar.gz"
            });
            Self {
                _root: root,
                install_dir,
                archive_path,
            }
        }

        fn prepare(&self) -> io::Result<PreparedUpdate> {
            prepare_update_in(&self.archive_path, &self.install_dir)
        }
    }

    fn valid_entries() -> Vec<(String, Vec<u8>, u32)> {
        vec![
            (MAIN_EXECUTABLE.into(), b"new main".to_vec(), 0o755),
            (WEB_INDEX.into(), b"new web".to_vec(), 0o644),
            (OCR_EXECUTABLE.into(), b"new ocr".to_vec(), 0o755),
            (README.into(), b"new readme".to_vec(), 0o644),
            (LICENSE.into(), b"new license".to_vec(), 0o644),
        ]
    }

    fn archive_name(name: &str) -> String {
        if name.starts_with('/') || name.starts_with("C:") {
            name.to_owned()
        } else {
            format!("{PACKAGE_ROOT}/{name}")
        }
    }

    #[cfg(windows)]
    fn write_archive(path: &Path, entries: &[(String, Vec<u8>, u32)]) {
        let file = File::create(path).unwrap();
        let mut archive = zip::ZipWriter::new(file);
        for (name, data, mode) in entries {
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(*mode);
            archive.start_file(archive_name(name), options).unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap();
    }

    #[cfg(not(windows))]
    fn set_raw_header_field(field: &mut [u8], value: &str) {
        assert!(value.len() <= field.len());
        field[..value.len()].copy_from_slice(value.as_bytes());
    }

    #[cfg(not(windows))]
    fn write_archive(path: &Path, entries: &[(String, Vec<u8>, u32)]) {
        let file = File::create(path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        for (name, data, mode) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(*mode);
            header.set_size(data.len() as u64);
            set_raw_header_field(&mut header.as_old_mut().name, &archive_name(name));
            header.set_cksum();
            archive.append(&header, data.as_slice()).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap();
    }

    #[cfg(windows)]
    fn write_link_archive(path: &Path) {
        let file = File::create(path).unwrap();
        let mut archive = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default().unix_permissions(0o120777);
        archive
            .start_file(format!("{PACKAGE_ROOT}/{MAIN_EXECUTABLE}"), options)
            .unwrap();
        archive.write_all(b"../../outside").unwrap();
        archive.finish().unwrap();
    }

    #[cfg(not(windows))]
    fn write_link_archive(path: &Path) {
        let file = File::create(path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut archive = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_mode(0o777);
        header.set_size(0);
        set_raw_header_field(
            &mut header.as_old_mut().name,
            &format!("{PACKAGE_ROOT}/{MAIN_EXECUTABLE}"),
        );
        set_raw_header_field(&mut header.as_old_mut().linkname, "../../outside");
        header.set_cksum();
        archive.append(&header, io::empty()).unwrap();
        archive.into_inner().unwrap().finish().unwrap();
    }

    fn assert_prepare_rejected(fixture: &Fixture) {
        assert!(fixture.prepare().is_err());
        assert_eq!(fs::read_dir(&fixture.install_dir).unwrap().count(), 0);
    }

    #[test]
    fn prepares_valid_archive_and_preserves_executable_bits() {
        let fixture = Fixture::new();
        write_archive(&fixture.archive_path, &valid_entries());
        let prepared = fixture.prepare().unwrap();
        assert_eq!(prepared.install_dir, fixture.install_dir);
        assert_eq!(
            prepared.staging_dir.parent(),
            Some(fixture.install_dir.as_path())
        );
        assert!(prepared.staging_dir.exists());
        assert_eq!(
            fs::read(prepared.package_dir.join(MAIN_EXECUTABLE)).unwrap(),
            b"new main"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(prepared.package_dir.join(MAIN_EXECUTABLE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert_eq!(
                fs::metadata(prepared.package_dir.join(OCR_EXECUTABLE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
    }

    #[test]
    fn rejects_traversal() {
        let fixture = Fixture::new();
        let mut entries = valid_entries();
        entries.push(("../../outside".into(), b"bad".to_vec(), 0o644));
        write_archive(&fixture.archive_path, &entries);
        assert_prepare_rejected(&fixture);
        assert!(
            !fixture
                .install_dir
                .parent()
                .unwrap()
                .join("outside")
                .exists()
        );
    }

    #[test]
    fn rejects_absolute_paths() {
        for absolute in ["/pr-desk-rs/pr-desk-rs", "C:/pr-desk-rs/pr-desk-rs"] {
            let fixture = Fixture::new();
            let mut entries = valid_entries();
            entries[0].0 = absolute.into();
            write_archive(&fixture.archive_path, &entries);
            assert_prepare_rejected(&fixture);
        }
    }

    #[test]
    fn rejects_links() {
        let fixture = Fixture::new();
        write_link_archive(&fixture.archive_path);
        assert_prepare_rejected(&fixture);
    }

    #[test]
    fn rejects_corrupt_archive() {
        let fixture = Fixture::new();
        fs::write(&fixture.archive_path, b"not an archive").unwrap();
        assert_prepare_rejected(&fixture);
    }

    #[test]
    fn rejects_missing_required_file() {
        let fixture = Fixture::new();
        let mut entries = valid_entries();
        entries.retain(|(name, _, _)| name != LICENSE);
        write_archive(&fixture.archive_path, &entries);
        assert_prepare_rejected(&fixture);
    }

    #[test]
    fn rejects_duplicate_managed_path() {
        let fixture = Fixture::new();
        let mut entries = valid_entries();
        #[cfg(not(windows))]
        entries.push((README.into(), b"duplicate".to_vec(), 0o644));
        #[cfg(windows)]
        entries.push(("LICENSE2".into(), b"duplicate".to_vec(), 0o644));
        write_archive(&fixture.archive_path, &entries);
        #[cfg(windows)]
        {
            let bytes = fs::read(&fixture.archive_path).unwrap();
            let from = format!("{PACKAGE_ROOT}/LICENSE2").into_bytes();
            let to = format!("{PACKAGE_ROOT}/{README}").into_bytes();
            let mut patched = Vec::with_capacity(bytes.len());
            let mut remaining = bytes.as_slice();
            while let Some(position) = remaining
                .windows(from.len())
                .position(|window| window == from)
            {
                patched.extend_from_slice(&remaining[..position]);
                patched.extend_from_slice(&to);
                remaining = &remaining[position + from.len()..];
            }
            patched.extend_from_slice(remaining);
            fs::write(&fixture.archive_path, patched).unwrap();
        }
        assert_prepare_rejected(&fixture);
    }

    fn write_old_installation(fixture: &Fixture) {
        for (name, data, _) in valid_entries() {
            let path = fixture.install_dir.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let data = String::from_utf8(data).unwrap().replace("new", "old");
            fs::write(path, data).unwrap();
        }
        fs::write(fixture.install_dir.join("webui/old-asset.js"), b"old asset").unwrap();
        fs::write(fixture.install_dir.join("config.toml"), b"user config").unwrap();
        fs::create_dir(fixture.install_dir.join("data")).unwrap();
        fs::write(fixture.install_dir.join("data/app.db"), b"user db").unwrap();
        fs::write(fixture.install_dir.join("review_prompt.md"), b"user prompt").unwrap();
        fs::write(fixture.install_dir.join("notes.txt"), b"user notes").unwrap();
    }

    fn assert_user_files(fixture: &Fixture) {
        assert_eq!(
            fs::read(fixture.install_dir.join("config.toml")).unwrap(),
            b"user config"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("data/app.db")).unwrap(),
            b"user db"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("review_prompt.md")).unwrap(),
            b"user prompt"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("notes.txt")).unwrap(),
            b"user notes"
        );
    }

    #[test]
    fn replacement_preserves_user_files() {
        let fixture = Fixture::new();
        write_old_installation(&fixture);
        write_archive(&fixture.archive_path, &valid_entries());
        let prepared = fixture.prepare().unwrap();
        apply_staged_update(&prepared.staging_dir, &prepared.install_dir).unwrap();
        for (name, data, _) in valid_entries() {
            assert_eq!(fs::read(fixture.install_dir.join(name)).unwrap(), data);
        }
        assert!(!fixture.install_dir.join("webui/old-asset.js").exists());
        assert_user_files(&fixture);
        assert!(!prepared.staging_dir.exists());
    }

    #[test]
    fn replacement_failure_rolls_back() {
        let fixture = Fixture::new();
        write_old_installation(&fixture);
        fs::remove_file(fixture.install_dir.join(OCR_EXECUTABLE)).unwrap();
        fs::remove_dir(fixture.install_dir.join("bin")).unwrap();
        fs::write(fixture.install_dir.join("bin"), b"blocks destination").unwrap();
        write_archive(&fixture.archive_path, &valid_entries());
        let prepared = fixture.prepare().unwrap();
        assert!(apply_staged_update(&prepared.staging_dir, &prepared.install_dir).is_err());
        assert_eq!(
            fs::read(fixture.install_dir.join(MAIN_EXECUTABLE)).unwrap(),
            b"old main"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("webui/index.html")).unwrap(),
            b"old web"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("webui/old-asset.js")).unwrap(),
            b"old asset"
        );
        assert_eq!(
            fs::read(fixture.install_dir.join("bin")).unwrap(),
            b"blocks destination"
        );
        assert_user_files(&fixture);
        assert!(!prepared.staging_dir.exists());
        assert_no_update_temp_dirs(&fixture);
    }

    #[test]
    fn new_program_spawn_failure_rolls_back_and_restarts_old_program() {
        let fixture = Fixture::new();
        write_old_installation(&fixture);
        write_archive(&fixture.archive_path, &valid_entries());
        let prepared = fixture.prepare().unwrap();
        let applied = AppliedUpdate::apply(&prepared.staging_dir, &prepared.install_dir).unwrap();
        assert_eq!(
            fs::read(fixture.install_dir.join(MAIN_EXECUTABLE)).unwrap(),
            b"new main"
        );

        let old_restarted = std::cell::Cell::new(false);
        let error = restart_with(
            applied,
            || Err(io::Error::other("injected new spawn failure")),
            || {
                assert_eq!(
                    fs::read(fixture.install_dir.join(MAIN_EXECUTABLE)).unwrap(),
                    b"old main"
                );
                assert_eq!(
                    fs::read(fixture.install_dir.join("webui/old-asset.js")).unwrap(),
                    b"old asset"
                );
                old_restarted.set(true);
                Ok(())
            },
        )
        .unwrap_err();

        assert!(error.to_string().contains("injected new spawn failure"));
        assert!(error.to_string().contains("已回滚到旧版本"));
        assert!(old_restarted.get());
        for (name, data, _) in valid_entries() {
            let old = String::from_utf8(data).unwrap().replace("new", "old");
            assert_eq!(
                fs::read(fixture.install_dir.join(name)).unwrap(),
                old.as_bytes()
            );
        }
        assert_user_files(&fixture);
        assert!(!prepared.staging_dir.exists());
        assert_no_update_temp_dirs(&fixture);
    }

    #[test]
    fn successful_new_program_spawn_commits_update() {
        let fixture = Fixture::new();
        write_old_installation(&fixture);
        write_archive(&fixture.archive_path, &valid_entries());
        let prepared = fixture.prepare().unwrap();
        let applied = AppliedUpdate::apply(&prepared.staging_dir, &prepared.install_dir).unwrap();

        restart_with(applied, || Ok(()), || panic!("不应启动旧程序")).unwrap();

        for (name, data, _) in valid_entries() {
            assert_eq!(fs::read(fixture.install_dir.join(name)).unwrap(), data);
        }
        assert_user_files(&fixture);
        assert!(!prepared.staging_dir.exists());
        assert_no_update_temp_dirs(&fixture);
    }

    #[test]
    fn helper_uses_its_own_cwd_and_new_app_restores_original_cwd() {
        let root = tempfile::tempdir().unwrap();
        let install_dir = root.path().join("install");
        let original_cwd = install_dir.join("webui");
        let helper_dir = root.path().join("helper");
        fs::create_dir_all(&original_cwd).unwrap();
        fs::create_dir(&helper_dir).unwrap();
        let staging_dir = install_dir.join(".pr-desk-rs-update-test");
        let prepared = PreparedUpdate {
            package_dir: staging_dir.join(PACKAGE_ROOT),
            staging_dir,
            install_dir: install_dir.clone(),
        };
        let helper_exe = helper_dir.join(MAIN_EXECUTABLE);

        let helper = helper_command(&helper_exe, &helper_dir, &prepared, &original_cwd);
        assert_eq!(helper.get_program(), helper_exe.as_os_str());
        assert_eq!(helper.get_current_dir(), Some(helper_dir.as_path()));

        let app = app_command(&install_dir, &original_cwd, &[]);
        assert_eq!(
            app.get_program(),
            install_dir.join(MAIN_EXECUTABLE).as_os_str()
        );
        assert_eq!(app.get_current_dir(), Some(original_cwd.as_path()));
    }

    #[test]
    fn parent_wait_rejects_zero_pid() {
        let error = wait_for_parent(0).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_parent_wait_rejects_pid_outside_pid_t_range() {
        let error = wait_for_parent(u32::MAX).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn proc_stat_zombie_detection_handles_parentheses_in_process_name() {
        assert!(proc_stat_is_zombie("123 (name) with) parentheses) Z 1 2 3"));
        assert!(!proc_stat_is_zombie("123 (name) S 1 2 3"));
    }

    fn assert_no_update_temp_dirs(fixture: &Fixture) {
        for entry in fs::read_dir(&fixture.install_dir).unwrap() {
            let name = entry.unwrap().file_name();
            let name = name.to_string_lossy();
            assert!(!name.starts_with(".pr-desk-rs-update-"));
            assert!(!name.starts_with(".pr-desk-rs-backup-"));
        }
    }
}
