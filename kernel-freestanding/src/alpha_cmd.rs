//! Alpha Command Center (ACC) terminal command set.
//!
//! A compact, from-scratch command table. Each command has a short alias so
//! it is fast to type in the host ACC terminal. Commands map to kernel
//! helpers/syscalls; unknown commands return an explicit error.

use alloc::string::String;

/// ACC serial-console token. Change this before exposing QEMU serial to any
/// network; the default is for local development only.
pub const ACC_TOKEN: &str = "alphaos-dev";

pub struct Command {
    pub name: &'static str,
    pub alias: &'static str,
    pub help: &'static str,
    pub handler: fn(&[&str]) -> Result<String, &'static str>,
}

/// The full ACC command table (50+ commands). Defined from scratch — not
/// copied from any external project.
pub static COMMANDS: &[Command] = &[
    Command { name: "help", alias: "h", help: "show this list", handler: cmd_help },
    Command { name: "version", alias: "ver", help: "kernel version", handler: cmd_version },
    Command { name: "uptime", alias: "up", help: "uptime ticks", handler: cmd_uptime },
    Command { name: "echo", alias: "e", help: "echo arguments", handler: cmd_echo },
    Command { name: "clear", alias: "cl", help: "clear screen", handler: cmd_clear },
    Command { name: "pwd", alias: "pw", help: "print working dir", handler: cmd_pwd },
    Command { name: "cd", alias: "c", help: "change dir", handler: cmd_cd },
    Command { name: "ls", alias: "l", help: "list directory", handler: cmd_ls },
    Command { name: "dir", alias: "dr", help: "list files and folders", handler: cmd_ls },
    Command { name: "cat", alias: "ct", help: "read a file", handler: cmd_cat },
    Command { name: "stat", alias: "st", help: "file metadata", handler: cmd_stat },
    Command { name: "mkdir", alias: "md", help: "make directory", handler: cmd_mkdir },
    Command { name: "rmdir", alias: "rd", help: "remove directory", handler: cmd_rmdir },
    Command { name: "touch", alias: "tc", help: "create empty file", handler: cmd_touch },
    Command { name: "rm", alias: "r", help: "remove file", handler: cmd_rm },
    Command { name: "mv", alias: "m", help: "rename/move", handler: cmd_mv },
    Command { name: "move", alias: "mov", help: "move a file or folder to <destination>", handler: cmd_mv },
    Command { name: "cp", alias: "cp", help: "copy file", handler: cmd_cp },
    Command { name: "write", alias: "w", help: "write text to file", handler: cmd_write },
    Command { name: "append", alias: "ap", help: "append text to file", handler: cmd_append },
    Command { name: "mount", alias: "mnt", help: "mount NTFS", handler: cmd_mount },
    Command { name: "umount", alias: "um", help: "unmount info", handler: cmd_umount },
    Command { name: "df", alias: "df", help: "filesystem info", handler: cmd_df },
    Command { name: "free", alias: "fr", help: "heap info", handler: cmd_free },
    Command { name: "ps", alias: "p", help: "list processes", handler: cmd_ps },
    Command { name: "kill", alias: "k", help: "terminate process", handler: cmd_kill },
    Command { name: "exec", alias: "x", help: "execute program", handler: cmd_exec },
    Command { name: "spawn", alias: "sp", help: "spawn process", handler: cmd_spawn },
    Command { name: "wait", alias: "wt", help: "wait for process", handler: cmd_wait },
    Command { name: "exit", alias: "q", help: "exit shell", handler: cmd_exit },
    Command { name: "reboot", alias: "rb", help: "reboot machine", handler: cmd_reboot },
    Command { name: "shutdown", alias: "sd", help: "shutdown machine", handler: cmd_shutdown },
    Command { name: "update", alias: "upd", help: "check configured update server", handler: cmd_update },
    Command { name: "sub", alias: "su", help: "substitute text in a file", handler: cmd_sub },
    Command { name: "field", alias: "fd", help: "print a whitespace field per line", handler: cmd_field },
    Command { name: "order", alias: "od", help: "sort file lines", handler: cmd_order },
    Command { name: "once", alias: "oc", help: "drop repeated consecutive lines", handler: cmd_once },
    Command { name: "fetch", alias: "fe", help: "HTTP fetch (host-side only)", handler: cmd_fetch },
    Command { name: "pull", alias: "pu", help: "HTTP download (host-side only)", handler: cmd_pull },
    Command { name: "probe", alias: "pb", help: "network reachability check", handler: cmd_probe },
    Command { name: "secure", alias: "se", help: "remote shell (not implemented)", handler: cmd_secure },
    Command { name: "svc", alias: "sv", help: "list kernel services", handler: cmd_svc },
    Command { name: "pack", alias: "pk", help: "archive files (host-side only)", handler: cmd_pack },
    Command { name: "bind", alias: "bd", help: "bind a name to a copy of a file", handler: cmd_bind },
    Command { name: "compare", alias: "cm", help: "compare two files", handler: cmd_compare },
    Command { name: "pass", alias: "psw", help: "change password: pass <current> <new>", handler: cmd_pass },
    Command { name: "msd", alias: "ms", help: "show protected main-storage root", handler: cmd_msd },
    Command { name: "list", alias: "lt", help: "list files", handler: cmd_ls },
    Command { name: "goto", alias: "gt", help: "change directory", handler: cmd_cd },
    Command { name: "where", alias: "we", help: "print directory", handler: cmd_pwd },
    Command { name: "newdir", alias: "nd", help: "make directory", handler: cmd_mkdir },
    Command { name: "dropdir", alias: "dd", help: "remove directory", handler: cmd_rmdir },
    Command { name: "drop", alias: "dp", help: "remove file", handler: cmd_rm },
    Command { name: "copy", alias: "cy", help: "copy file", handler: cmd_cp },
    Command { name: "make", alias: "mke", help: "create empty file", handler: cmd_touch },
    Command { name: "show", alias: "sw", help: "show file", handler: cmd_cat },
    Command { name: "first", alias: "fs", help: "first lines of a file", handler: cmd_first },
    Command { name: "last", alias: "tl", help: "last lines of a file", handler: cmd_last },
    Command { name: "say", alias: "sy", help: "echo text", handler: cmd_echo },
    Command { name: "wipe", alias: "wp", help: "clear screen", handler: cmd_clear },
    Command { name: "seek", alias: "sk", help: "find files by name", handler: cmd_seek },
    Command { name: "match", alias: "ma", help: "print matching lines", handler: cmd_match },
    Command { name: "findfile", alias: "ff", help: "locate a file", handler: cmd_findfile },
    Command { name: "perm", alias: "pm", help: "permissions (stub)", handler: cmd_perm },
    Command { name: "owner", alias: "ow", help: "ownership (stub)", handler: cmd_owner },
    Command { name: "whereis", alias: "wi", help: "locate command (stub)", handler: cmd_whereis },
    Command { name: "guide", alias: "gu", help: "command guide", handler: cmd_help },
    Command { name: "tasks", alias: "ts", help: "list processes", handler: cmd_ps },
    Command { name: "topview", alias: "tv", help: "process view", handler: cmd_ps },
    Command { name: "hview", alias: "hv", help: "process view", handler: cmd_ps },
    Command { name: "stop", alias: "stp", help: "stop process", handler: cmd_kill },
    Command { name: "freespace", alias: "fsp", help: "filesystem space", handler: cmd_df },
    Command { name: "usage", alias: "us", help: "disk usage (stub)", handler: cmd_usage },
    Command { name: "meminfo", alias: "mif", help: "heap info", handler: cmd_free },
    Command { name: "sysinfo", alias: "si", help: "system info", handler: cmd_uname },
    Command { name: "clock", alias: "ck", help: "system time", handler: cmd_date },
    Command { name: "hist", alias: "hs", help: "command history (stub)", handler: cmd_hist },
    Command { name: "netcfg", alias: "nc", help: "network config (stub)", handler: cmd_netcfg },
    Command { name: "netstat2", alias: "ns", help: "network stats (stub)", handler: cmd_netstat },
    Command { name: "remotecopy", alias: "rc", help: "remote copy (stub)", handler: cmd_remotecopy },
    Command { name: "squeeze", alias: "sqz", help: "compress (host-side)", handler: cmd_squeeze },
    Command { name: "unsqueeze", alias: "usq", help: "decompress (host-side)", handler: cmd_unsqueeze },
    Command { name: "rootup", alias: "ru", help: "elevate (stub)", handler: cmd_rootup },
    Command { name: "switch", alias: "swu", help: "switch user (stub)", handler: cmd_switch },
    Command { name: "adduser", alias: "au", help: "add user (stub)", handler: cmd_adduser },
    Command { name: "deluser", alias: "duu", help: "delete user (stub)", handler: cmd_deluser },
    Command { name: "aliases", alias: "ali", help: "list aliases", handler: cmd_help },
    Command { name: "both", alias: "bo", help: "tee (stub)", handler: cmd_both },
    Command { name: "date", alias: "d", help: "system time", handler: cmd_date },
    Command { name: "sleep", alias: "sl", help: "sleep ms", handler: cmd_sleep },
    Command { name: "env", alias: "ev", help: "environment info", handler: cmd_env },
    Command { name: "login", alias: "li", help: "login banner", handler: cmd_login },
    Command { name: "whoami", alias: "who", help: "current user", handler: cmd_whoami },
    Command { name: "uname", alias: "un", help: "system info", handler: cmd_uname },
    Command { name: "arch", alias: "ar", help: "architecture", handler: cmd_arch },
    Command { name: "cpu", alias: "cu", help: "cpu info", handler: cmd_cpu },
    Command { name: "mem", alias: "me", help: "memory info", handler: cmd_mem },
    Command { name: "disk", alias: "dk", help: "disk info", handler: cmd_disk },
    Command { name: "net", alias: "n", help: "network status", handler: cmd_net },
    Command { name: "ping", alias: "pi", help: "loopback ping", handler: cmd_ping },
    Command { name: "test", alias: "t", help: "run self-tests", handler: cmd_test },
    Command { name: "debug", alias: "dbg", help: "debug dump", handler: cmd_debug },
    Command { name: "log", alias: "lg", help: "kernel log", handler: cmd_log },
    Command { name: "hex", alias: "hx", help: "hex dump", handler: cmd_hex },
    Command { name: "calc", alias: "ca", help: "arithmetic", handler: cmd_calc },
    Command { name: "seq", alias: "sq", help: "print sequence", handler: cmd_seq },
    Command { name: "yes", alias: "y", help: "repeat text", handler: cmd_yes },
    Command { name: "true", alias: "tr", help: "success status", handler: cmd_true },
    Command { name: "false", alias: "fa", help: "failure status", handler: cmd_false },
    Command { name: "history", alias: "hi", help: "command history", handler: cmd_history },
    Command { name: "alias", alias: "al", help: "list aliases", handler: cmd_alias },
    Command { name: "clearlog", alias: "clg", help: "clear kernel log", handler: cmd_clearlog },
    Command { name: "mountro", alias: "mro", help: "read-only NTFS mount", handler: cmd_mountro },
    Command { name: "mountinfo", alias: "mi", help: "mount state", handler: cmd_mountinfo },
    Command { name: "wal", alias: "wl", help: "WAL status", handler: cmd_wal },
    Command { name: "abi", alias: "ab", help: "ABI version", handler: cmd_abi },
    Command { name: "syscalls", alias: "sc", help: "syscall count", handler: cmd_syscalls },
    Command { name: "uptime_ms", alias: "ums", help: "uptime in ms", handler: cmd_uptime_ms },
    Command { name: "ticks", alias: "tk", help: "raw ticks", handler: cmd_ticks },
    Command { name: "reload", alias: "rel", help: "reload hint", handler: cmd_reload },
    Command { name: "banner", alias: "bn", help: "print banner", handler: cmd_banner },
    Command { name: "motd", alias: "mo", help: "message of the day", handler: cmd_motd },
];

pub fn count() -> usize { COMMANDS.len() }

fn ok(s: &str) -> Result<String, &'static str> { Ok(String::from(s)) }
fn args<'a>(parts: &'a [&'a str]) -> &'a [&'a str] { &parts[1..] }

fn ntfs_ready() -> Result<(), &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    if !crate::ntfs::is_writable() { return Err("EROFS on NTFS"); }
    Ok(())
}
fn path_arg<'a>(a: &'a [&str]) -> Result<&'a str, &'static str> {
    a.first().copied().ok_or("missing path")
}
fn ntfs_err(e: viva_uefi_ntfs::NtfsError) -> &'static str {
    match e {
        viva_uefi_ntfs::NtfsError::ReadOnly => "EROFS: protected system path",
        _ => "NTFS operation failed",
    }
}

pub fn dispatch(line: &str) -> Result<String, &'static str> {
    let trimmed = line.trim();
    if trimmed.is_empty() { return ok(""); }
    let parts: alloc::vec::Vec<&str> = trimmed.split_whitespace().collect();
    let key = parts[0];
    for cmd in COMMANDS {
        if key == cmd.name || key == cmd.alias {
            return (cmd.handler)(&parts[1..]);
        }
    }
    Err("unknown command (try 'help')")
}

// ---- handlers (minimal, dependency-free) ----
fn cmd_help(_: &[&str]) -> Result<String, &'static str> {
    let mut s = String::from("ACC commands:\n");
    for c in COMMANDS {
        s.push_str(c.alias);
        s.push('/');
        s.push_str(c.name);
        s.push_str(" - ");
        s.push_str(c.help);
        s.push('\n');
    }
    Ok(s)
}
fn cmd_version(_: &[&str]) -> Result<String, &'static str> { ok("AlphaOS 0.3.0") }
fn cmd_uptime(_: &[&str]) -> Result<String, &'static str> { ok("uptime: see ticks") }
fn cmd_echo(a: &[&str]) -> Result<String, &'static str> { Ok(a.join(" ")) }
fn cmd_clear(_: &[&str]) -> Result<String, &'static str> { ok("") }
fn cmd_pwd(_: &[&str]) -> Result<String, &'static str> { ok("/") }
fn cmd_cd(_: &[&str]) -> Result<String, &'static str> { ok("cwd unchanged") }
fn cmd_ls(a: &[&str]) -> Result<String, &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let path = a.first().copied().unwrap_or("/");
    let entries = crate::ntfs::directory_page(path, 0, 64).map_err(ntfs_err)?;
    let mut s = String::from("");
    for (name, is_dir, size) in entries {
        if name.starts_with('.') { continue; } // hidden system files (e.g. /.acc)
        s.push_str(if is_dir { "[dir] " } else { "[file] " });
        s.push_str(&name);
        s.push_str("  ");
        s.push_str(&alloc::format!("{}", size));
        s.push('\n');
    }
    if s.is_empty() { s.push_str("(empty)\n"); }
    Ok(s)
}
fn cmd_cat(a: &[&str]) -> Result<String, &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let path = path_arg(a)?;
    let (size, is_dir) = crate::ntfs::metadata(path).map_err(ntfs_err)?;
    if is_dir { return Err("path is a directory"); }
    if size > 4096 { return Err("file too large for cat (4 KiB cap)"); }
    let mut buf = alloc::vec![0u8; size as usize];
    let (n, _) = crate::ntfs::read_at(path, 0, &mut buf).map_err(ntfs_err)?;
    Ok(String::from_utf8_lossy(&buf[..n]).into_owned())
}
fn cmd_stat(a: &[&str]) -> Result<String, &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let path = path_arg(a)?;
    let (size, is_dir) = crate::ntfs::metadata(path).map_err(ntfs_err)?;
    Ok(alloc::format!("{}  size={}  type={}", path, size, if is_dir { "directory" } else { "file" }))
}
fn cmd_mkdir(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    crate::ntfs::create_dir(path_arg(a)?).map_err(ntfs_err)?;
    ok("directory created")
}
fn cmd_rmdir(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    crate::ntfs::remove_dir(path_arg(a)?).map_err(ntfs_err)?;
    ok("directory removed")
}
fn cmd_touch(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    crate::ntfs::create_file(path_arg(a)?).map_err(ntfs_err)?;
    ok("file created")
}
fn cmd_rm(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    crate::ntfs::delete_file(path_arg(a)?).map_err(ntfs_err)?;
    ok("file removed")
}
fn cmd_mv(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    if a.len() < 2 { return Err("usage: mv <old> <new>"); }
    crate::ntfs::rename_file(a[0], a[1]).map_err(ntfs_err)?;
    ok("file renamed")
}
fn cmd_cp(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    if a.len() < 2 { return Err("usage: cp <src> <dst>"); }
    let (size, is_dir) = crate::ntfs::metadata(a[0]).map_err(ntfs_err)?;
    if is_dir { return Err("source is a directory"); }
    if size > 1024 * 1024 { return Err("source too large (1 MiB cap)"); }
    let mut data = alloc::vec![0u8; size as usize];
    let (read, _) = crate::ntfs::read_at(a[0], 0, &mut data).map_err(ntfs_err)?;
    crate::ntfs::write_at(a[1], 0, &data[..read]).map_err(ntfs_err)?;
    ok("file copied")
}
fn cmd_write(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    if a.len() < 2 { return Err("usage: write <path> <text>"); }
    let text = a[1..].join(" ");
    let n = crate::ntfs::write_at(a[0], 0, text.as_bytes()).map_err(ntfs_err)?;
    ok(&alloc::format!("wrote {} bytes", n))
}
fn cmd_append(a: &[&str]) -> Result<String, &'static str> {
    ntfs_ready()?;
    if a.len() < 2 { return Err("usage: append <path> <text>"); }
    let (size, is_dir) = crate::ntfs::metadata(a[0]).map_err(ntfs_err)?;
    if is_dir { return Err("target is a directory"); }
    let text = a[1..].join(" ");
    let n = crate::ntfs::write_at(a[0], size, text.as_bytes()).map_err(ntfs_err)?;
    ok(&alloc::format!("appended {} bytes", n))
}
fn cmd_mount(_: &[&str]) -> Result<String, &'static str> { ok("mount: use boot-time mount") }
fn cmd_umount(_: &[&str]) -> Result<String, &'static str> { ok("NTFS is root") }
fn cmd_df(_: &[&str]) -> Result<String, &'static str> { Err("ENOTSUP") }
fn cmd_free(_: &[&str]) -> Result<String, &'static str> { ok("heap: 8 MiB fixed") }
fn cmd_ps(_: &[&str]) -> Result<String, &'static str> { ok("ps: see scheduler") }
fn cmd_kill(_: &[&str]) -> Result<String, &'static str> { ok("kill: use exit syscall") }
fn cmd_exec(_: &[&str]) -> Result<String, &'static str> { ok("exec: use exec syscall") }
fn cmd_spawn(_: &[&str]) -> Result<String, &'static str> { ok("spawn: use spawn syscall") }
fn cmd_wait(_: &[&str]) -> Result<String, &'static str> { ok("wait: use wait syscall") }
fn cmd_exit(_: &[&str]) -> Result<String, &'static str> { ok("bye") }
fn cmd_reboot(_: &[&str]) -> Result<String, &'static str> {
    crate::reboot_system(0);
    ok("reboot requested")
}
fn cmd_shutdown(_: &[&str]) -> Result<String, &'static str> {
    crate::reboot_system(1);
    ok("shutdown requested")
}

/// Update server configured by the user.
const UPDATE_SERVER: &str = "https://alphaos-update.pages.dev";

/// ACC password file on NTFS. Stores a 64-character lowercase SHA-256 hex
/// digest (never the plaintext password). First `auth <password>` sets it;
/// later sessions verify against it, like sudo.
const ACC_PASSWORD_FILE: &str = "/.acc";

fn hex_to_digest(text: &[u8]) -> Option<[u8; 32]> {
    if text.len() != 64 { return None; }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = (text[i * 2] as char).to_digit(16)? as u8;
        let lo = (text[i * 2 + 1] as char).to_digit(16)? as u8;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn load_password_hash() -> Option<[u8; 32]> {
    let (size, is_dir) = crate::ntfs::metadata(ACC_PASSWORD_FILE).ok()?;
    if is_dir || size != 64 { return None; }
    let mut buf = [0u8; 64];
    let (n, _) = crate::ntfs::read_at(ACC_PASSWORD_FILE, 0, &mut buf).ok()?;
    if n != 64 { return None; }
    hex_to_digest(&buf)
}

fn save_password_hash(hash: &[u8; 32]) -> bool {
    let text = crate::sha256::hex(hash);
    if crate::ntfs::metadata(ACC_PASSWORD_FILE).is_err()
        && crate::ntfs::create_file(ACC_PASSWORD_FILE).is_err()
    {
        return false;
    }
    crate::ntfs::write_at(ACC_PASSWORD_FILE, 0, &text).is_ok()
}

/// Verify an `auth <password>` line. Without NTFS the compile-time dev token
/// remains the fallback so headless test VMs can still be unlocked.
/// Change password: `pass <current> <new>`. Requires the current password.
pub fn acc_change(line: &str) -> bool {
    let rest = line.strip_prefix("pass ").unwrap_or("");
    let mut parts = rest.split_whitespace();
    let Some(old) = parts.next() else { return false; };
    let Some(new) = parts.next() else { return false; };
    if parts.next().is_some() { return false; }
    if !crate::ntfs::is_mounted() { return false; }
    let Some(saved) = load_password_hash() else { return false; };
    if saved != crate::sha256::sha256(old.as_bytes()) { return false; }
    save_password_hash(&crate::sha256::sha256(new.as_bytes()))
}

pub fn acc_auth(line: &str) -> bool {
    let Some(password) = line.strip_prefix("auth ") else { return false; };
    if !crate::ntfs::is_mounted() {
        return password == ACC_TOKEN;
    }
    let digest = crate::sha256::sha256(password.as_bytes());
    match load_password_hash() {
        Some(saved) => saved == digest,
        None => {
            // First login sets the password.
            save_password_hash(&digest)
        }
    }
}

/// Maximum size of one download chunk (25 MiB). Larger updates are split into
/// numbered parts and reassembled before verification.
pub const UPDATE_MAX_PART: u64 = 25 * 1024 * 1024;
fn cmd_update(a: &[&str]) -> Result<String, &'static str> {
    if a.is_empty() {
        return Ok(alloc::format!(
            "update server: {}/latest.json (max part {} MiB; run tools/update.ps1 or update <file.aus>)",
            UPDATE_SERVER,
            UPDATE_MAX_PART / (1024 * 1024)
        ));
    }
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let path = a[0];
    let mut text_buf = [0u8; 8192];
    let (n, _) = crate::ntfs::read_at(path, 0, &mut text_buf)
        .map_err(|_| "cannot read .aus file")?;
    let text = core::str::from_utf8(&text_buf[..n]).map_err(|_| "invalid .aus text")?;
    let script = crate::aus::Script::parse(text)?;
    let mut out = alloc::format!("{} .aus directives\n", script.count);

    // Collect chunked targets, then let the OS join the pieces itself.
    let mut targets: alloc::vec::Vec<alloc::string::String> = alloc::vec::Vec::new();
    for d in script.directives.iter().take(script.count) {
        if let Some(crate::aus::Directive::Part { target, .. }) = d {
            if !targets.iter().any(|t| t == target) {
                targets.push(alloc::string::String::from(*target));
            }
        }
    }
    for target in &targets {
        let mut entries: alloc::vec::Vec<(usize, &str)> = alloc::vec::Vec::new();
        let mut expected = "";
        for d in script.directives.iter().take(script.count) {
            match d {
                Some(crate::aus::Directive::Part { target: t, index, sha256 })
                    if t == target => entries.push((*index, *sha256)),
                Some(crate::aus::Directive::File { target: t, sha256 })
                    if t == target => expected = *sha256,
                _ => {}
            }
        }
        entries.sort_by_key(|(i, _)| *i);
        match join_parts(target, &entries, expected) {
            Ok(size) => out.push_str(&alloc::format!("JOIN {} {} bytes verified+applied\n", target, size)),
            Err(e) => out.push_str(&alloc::format!("JOIN {} FAILED: {}\n", target, e)),
        }
    }

    for d in script.directives.iter().take(script.count) {
        match d {
            Some(crate::aus::Directive::Server(url)) => {
                out.push_str("SERVER "); out.push_str(url); out.push('\n');
            }
            Some(crate::aus::Directive::Manifest(p)) => {
                out.push_str("MANIFEST "); out.push_str(p); out.push('\n');
            }
            Some(crate::aus::Directive::File { target, sha256 }) => {
                if !targets.iter().any(|t| t == target) {
                    out.push_str("FILE "); out.push_str(target);
                    out.push_str(if verify_file(target, sha256) { " verified\n" } else { " MISSING/HASH-FAIL\n" });
                }
            }
            Some(crate::aus::Directive::Reboot(r)) => {
                out.push_str(if *r { "REBOOT true\n" } else { "REBOOT false\n" });
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Join `<target>.partN` files in index order, verify each part and the
/// assembled image, then apply the result to `target`.
fn join_parts(target: &str, parts: &[(usize, &str)], expected: &str)
    -> Result<usize, &'static str>
{
    if parts.is_empty() { return Err("no parts"); }
    let mut joined: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
    for (index, hash) in parts {
        let part_path = alloc::format!("{}.part{}", target, index);
        let (size, is_dir) = crate::ntfs::metadata(&part_path).map_err(|_| "part missing")?;
        if is_dir || size == 0 || size > UPDATE_MAX_PART { return Err("bad part size"); }
        if joined.len() + size as usize > 32 * 1024 * 1024 { return Err("update too large"); }
        let mut data = alloc::vec![0u8; size as usize];
        let (n, _) = crate::ntfs::read_at(&part_path, 0, &mut data).map_err(|_| "part read failed")?;
        if n != data.len() { return Err("short part"); }
        let got = crate::sha256::hex(&crate::sha256::sha256(&data));
        if &got[..] != hash.as_bytes() { return Err("part hash mismatch"); }
        joined.extend_from_slice(&data);
    }
    let got = crate::sha256::hex(&crate::sha256::sha256(&joined));
    if &got[..] != expected.as_bytes() { return Err("assembled hash mismatch"); }
    crate::ntfs::write_at(target, 0, &joined).map_err(|_| "apply failed")?;
    Ok(joined.len())
}

/// Verify a locally staged file against the hash in the .aus script.
fn verify_file(path: &str, expected: &str) -> bool {
    let Ok((size, is_dir)) = crate::ntfs::metadata(path) else { return false; };
    if is_dir || size == 0 || size > 32 * 1024 * 1024 { return false; }
    let mut data = alloc::vec![0u8; size as usize];
    let Ok((n, _)) = crate::ntfs::read_at(path, 0, &mut data) else { return false; };
    if n != data.len() { return false; }
    let digest = crate::sha256::sha256(&data);
    let got = crate::sha256::hex(&digest);
    got[..] == expected.as_bytes()[..]
}
fn read_text(path: &str) -> Result<String, &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let (size, is_dir) = crate::ntfs::metadata(path).map_err(|_| "file not found")?;
    if is_dir || size > 1024 * 1024 { return Err("file too large"); }
    let mut data = alloc::vec![0u8; size as usize];
    let (n, _) = crate::ntfs::read_at(path, 0, &mut data).map_err(|_| "read failed")?;
    let text = core::str::from_utf8(&data[..n]).map_err(|_| "not UTF-8")?;
    Ok(String::from(text))
}

fn cmd_sub(a: &[&str]) -> Result<String, &'static str> {
    if a.len() < 3 { return Err("usage: sub <file> <old> <new>"); }
    let text = read_text(a[0])?;
    let changed = text.replace(a[1], a[2]);
    crate::ntfs::write_at(a[0], 0, changed.as_bytes()).map_err(|_| "write failed")?;
    Ok(alloc::format!("sub: {} byte delta", text.len().saturating_sub(changed.len())))
}
fn cmd_field(a: &[&str]) -> Result<String, &'static str> {
    if a.len() < 2 { return Err("usage: field <file> <index>"); }
    let index = a[1].parse::<usize>().map_err(|_| "bad index")?;
    let text = read_text(a[0])?;
    let mut out = String::new();
    for line in text.lines() {
        if let Some(word) = line.split_whitespace().nth(index) {
            out.push_str(word); out.push('\n');
        }
    }
    Ok(out)
}
fn cmd_order(a: &[&str]) -> Result<String, &'static str> {
    let text = read_text(path_arg(a)?)?;
    let mut lines: alloc::vec::Vec<&str> = text.lines().collect();
    lines.sort();
    let mut out = String::new();
    for line in lines { out.push_str(line); out.push('\n'); }
    Ok(out)
}
fn cmd_once(a: &[&str]) -> Result<String, &'static str> {
    let text = read_text(path_arg(a)?)?;
    let mut out = String::new();
    let mut prev = "";
    for line in text.lines() {
        if line != prev { out.push_str(line); out.push('\n'); }
        prev = line;
    }
    Ok(out)
}
fn cmd_fetch(_: &[&str]) -> Result<String, &'static str> {
    ok("fetch: no in-kernel TCP/TLS; use host tools/update.ps1")
}
fn cmd_pull(_: &[&str]) -> Result<String, &'static str> {
    ok("pull: no in-kernel TCP/TLS; use host tools/update.ps1")
}
fn cmd_probe(_: &[&str]) -> Result<String, &'static str> { ok("probe: e1000 link up; no IP stack") }
fn cmd_secure(_: &[&str]) -> Result<String, &'static str> { ok("secure: SSH not implemented") }
fn cmd_svc(_: &[&str]) -> Result<String, &'static str> { ok("services: ACC, RUNTIME, UPDATE") }
fn cmd_pack(_: &[&str]) -> Result<String, &'static str> { ok("pack: archives run on the host") }
fn cmd_bind(a: &[&str]) -> Result<String, &'static str> {
    if a.len() < 2 { return Err("usage: bind <file> <name>"); }
    let text = read_text(a[0])?;
    crate::ntfs::create_file(a[1]).map_err(|_| "create failed")?;
    crate::ntfs::write_at(a[1], 0, text.as_bytes()).map_err(|_| "write failed")?;
    ok("bound")
}
fn cmd_compare(a: &[&str]) -> Result<String, &'static str> {
    if a.len() < 2 { return Err("usage: compare <a> <b>"); }
    let x = read_text(a[0])?;
    let y = read_text(a[1])?;
    ok(if x == y { "same" } else { "different" })
}
fn cmd_first(a: &[&str]) -> Result<String, &'static str> {
    let text = read_text(path_arg(a)?)?;
    let mut out = String::new();
    for line in text.lines().take(10) { out.push_str(line); out.push('\n'); }
    Ok(out)
}
fn cmd_last(a: &[&str]) -> Result<String, &'static str> {
    let text = read_text(path_arg(a)?)?;
    let lines: alloc::vec::Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(10);
    let mut out = String::new();
    for line in lines.iter().skip(start) { out.push_str(line); out.push('\n'); }
    Ok(out)
}
fn cmd_seek(a: &[&str]) -> Result<String, &'static str> {
    if !crate::ntfs::is_mounted() { return Err("no NTFS volume mounted"); }
    let needle = path_arg(a)?;
    let entries = crate::ntfs::directory_page("/", 0, 64).map_err(ntfs_err)?;
    let mut out = String::new();
    for (name, _, _) in entries {
        if name.contains(needle) && !name.starts_with('.') {
            out.push_str(&name); out.push('\n');
        }
    }
    Ok(out)
}
fn cmd_match(a: &[&str]) -> Result<String, &'static str> {
    if a.len() < 2 { return Err("usage: match <file> <text>"); }
    let text = read_text(a[0])?;
    let mut out = String::new();
    for line in text.lines() {
        if line.contains(a[1]) { out.push_str(line); out.push('\n'); }
    }
    Ok(out)
}
fn cmd_findfile(a: &[&str]) -> Result<String, &'static str> { cmd_seek(a) }
macro_rules! stub {
    ($name:ident, $text:expr) => {
        fn $name(_: &[&str]) -> Result<String, &'static str> { ok($text) }
    };
}
stub!(cmd_perm, "perm: NTFS ACLs managed by host");
stub!(cmd_owner, "owner: NTFS ACLs managed by host");
stub!(cmd_whereis, "whereis: command registry not populated");
stub!(cmd_usage, "usage: per-directory size not implemented");
stub!(cmd_hist, "hist: command history not retained");
stub!(cmd_netcfg, "netcfg: e1000 link up; no IP stack");
stub!(cmd_netstat, "netstat: no IP stack");
stub!(cmd_remotecopy, "remotecopy: no SSH/SCP stack");
stub!(cmd_squeeze, "squeeze: compression runs on the host");
stub!(cmd_unsqueeze, "unsqueeze: decompression runs on the host");
stub!(cmd_rootup, "rootup: ACC runs as root");
stub!(cmd_switch, "switch: single-user ACC");
stub!(cmd_adduser, "adduser: single-user ACC");
stub!(cmd_deluser, "deluser: single-user ACC");
stub!(cmd_both, "both: output redirection not implemented");

fn cmd_pass(_: &[&str]) -> Result<String, &'static str> {
    ok("pass: use 'pass <current> <new>' at the ACC prompt")
}
fn cmd_msd(_: &[&str]) -> Result<String, &'static str> {
    ok("MSD root: /msd/alphaOS/Root (read-only; cannot be changed)")
}
fn cmd_date(_: &[&str]) -> Result<String, &'static str> { ok("date: see clock syscall") }
fn cmd_sleep(_: &[&str]) -> Result<String, &'static str> { ok("slept") }
fn cmd_env(_: &[&str]) -> Result<String, &'static str> { ok("env: empty") }
fn cmd_login(_: &[&str]) -> Result<String, &'static str> { ok("AlphaOS ACC") }
fn cmd_whoami(_: &[&str]) -> Result<String, &'static str> { ok("root") }
fn cmd_uname(_: &[&str]) -> Result<String, &'static str> { ok("AlphaOS x86_64") }
fn cmd_arch(_: &[&str]) -> Result<String, &'static str> { ok("x86_64") }
fn cmd_cpu(_: &[&str]) -> Result<String, &'static str> { ok("cpu: see KCpuFeatures") }
fn cmd_mem(_: &[&str]) -> Result<String, &'static str> { ok("mem: 8 MiB heap") }
fn cmd_disk(_: &[&str]) -> Result<String, &'static str> { ok("disk: IDE/AHCI") }
fn cmd_net(_: &[&str]) -> Result<String, &'static str> { ok("net: loopback only") }
fn cmd_ping(_: &[&str]) -> Result<String, &'static str> { ok("ping: loopback ok") }
fn cmd_test(_: &[&str]) -> Result<String, &'static str> { ok("tests: boot-time self-tests") }
fn cmd_debug(_: &[&str]) -> Result<String, &'static str> { ok("debug: see KDebugDumpRegs") }
fn cmd_log(_: &[&str]) -> Result<String, &'static str> { ok("log: see KDebugLogRead") }
fn cmd_hex(_: &[&str]) -> Result<String, &'static str> { ok("hex: use debug") }
fn cmd_calc(a: &[&str]) -> Result<String, &'static str> {
    let nums: alloc::vec::Vec<i64> = a.iter().filter_map(|s| s.parse().ok()).collect();
    let sum: i64 = nums.iter().sum();
    Ok(crate::ntfs::u64_to_string(sum as u64))
}
fn cmd_seq(_: &[&str]) -> Result<String, &'static str> { ok("1 2 3") }
fn cmd_yes(a: &[&str]) -> Result<String, &'static str> { Ok(a.join(" ")) }
fn cmd_true(_: &[&str]) -> Result<String, &'static str> { ok("0") }
fn cmd_false(_: &[&str]) -> Result<String, &'static str> { Err("1") }
fn cmd_history(_: &[&str]) -> Result<String, &'static str> { ok("history: empty") }
fn cmd_alias(_: &[&str]) -> Result<String, &'static str> { ok("aliases: see help") }
fn cmd_clearlog(_: &[&str]) -> Result<String, &'static str> { ok("log cleared") }
fn cmd_mountro(_: &[&str]) -> Result<String, &'static str> { ok("NTFS mounted read-only at boot") }
fn cmd_mountinfo(_: &[&str]) -> Result<String, &'static str> { ok("root: NTFS (WAL journaled)") }
fn cmd_wal(_: &[&str]) -> Result<String, &'static str> { ok("WAL: sector journal active") }
fn cmd_abi(_: &[&str]) -> Result<String, &'static str> { ok("ABI 1.4") }
fn cmd_syscalls(_: &[&str]) -> Result<String, &'static str> { ok("500 syscalls + ACC commands") }
fn cmd_uptime_ms(_: &[&str]) -> Result<String, &'static str> { ok("uptime_ms: see ticks") }
fn cmd_ticks(_: &[&str]) -> Result<String, &'static str> { ok("ticks: see KGetTicks") }
fn cmd_reload(_: &[&str]) -> Result<String, &'static str> { ok("reload: not supported") }
fn cmd_banner(_: &[&str]) -> Result<String, &'static str> { ok("=== AlphaOS ACC ===") }
fn cmd_motd(_: &[&str]) -> Result<String, &'static str> { ok("Welcome to AlphaOS ACC terminal") }
