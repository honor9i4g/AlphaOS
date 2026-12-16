//! .aus — AlphaOS Update Script parser.
//!
//! Plain text, one directive per line. `#` starts a comment. The ACC terminal
//! parses this file from NTFS; the HTTPS download itself is performed by the
//! host-side `tools/update.ps1` because the freestanding kernel has no network
//! stack yet.
//!
//! Directives:
//!   SERVER <url>                     update server base URL
//!   MANIFEST <path>                  manifest path on the server
//!   FILE <target> <sha256>           single-file update with hash
//!   PART <target> <index> <sha256>   chunk of a larger update
//!   REBOOT <true|false>              reboot after applying

pub const MAX_DIRECTIVES: usize = 32;
pub const MAX_LINE: usize = 256;

#[derive(Clone, Copy)]
pub enum Directive<'a> {
    Server(&'a str),
    Manifest(&'a str),
    File { target: &'a str, sha256: &'a str },
    Part { target: &'a str, index: usize, sha256: &'a str },
    Reboot(bool),
}

pub struct Script<'a> {
    pub directives: [Option<Directive<'a>>; MAX_DIRECTIVES],
    pub count: usize,
}

impl<'a> Script<'a> {
    pub fn parse(text: &'a str) -> Result<Self, &'static str> {
        let mut directives = [None; MAX_DIRECTIVES];
        let mut count = 0usize;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') { continue; }
            if line.len() > MAX_LINE { return Err("aus line too long"); }
            if count >= MAX_DIRECTIVES { return Err("aus too many directives"); }
            let mut fields = line.split_whitespace();
            let key = fields.next().ok_or("aus empty directive")?;
            let d = match key {
                "SERVER" => Directive::Server(fields.next().ok_or("aus SERVER missing url")?),
                "MANIFEST" => Directive::Manifest(fields.next().ok_or("aus MANIFEST missing path")?),
                "FILE" => {
                    let target = fields.next().ok_or("aus FILE missing target")?;
                    let sha256 = fields.next().ok_or("aus FILE missing sha256")?;
                    if sha256.len() != 64 { return Err("aus bad sha256 length"); }
                    Directive::File { target, sha256 }
                }
                "PART" => {
                    let target = fields.next().ok_or("aus PART missing target")?;
                    let index = fields.next().ok_or("aus PART missing index")?
                        .parse::<usize>().map_err(|_| "aus bad PART index")?;
                    let sha256 = fields.next().ok_or("aus PART missing sha256")?;
                    if sha256.len() != 64 { return Err("aus bad sha256 length"); }
                    Directive::Part { target, index, sha256 }
                }
                "REBOOT" => match fields.next().ok_or("aus REBOOT missing value")? {
                    "true" => Directive::Reboot(true),
                    "false" => Directive::Reboot(false),
                    _ => return Err("aus bad REBOOT value"),
                },
                _ => return Err("aus unknown directive"),
            };
            if fields.next().is_some() { return Err("aus extra fields"); }
            directives[count] = Some(d);
            count += 1;
        }
        if count == 0 { return Err("aus empty script"); }
        Ok(Self { directives, count })
    }
}
