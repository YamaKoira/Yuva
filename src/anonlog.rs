//! Log lines without anyone's paths or file names in them: `H:\home\yama\Pictures\cat 2.png` is written as
//! `H:\path\to\file.png`, `/run/media/yama/Data/Music` as `/path/to/folder`. The drive letter and the extension
//! stay, since they help when something goes wrong. Shared by Yile and Yuva: keep both copies the same.

#![allow(dead_code)]

/// `line` with every path in it replaced.
pub fn anonymize(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < chars.len() {
        if let Some((start_root, after_root, sep)) = path_start(&chars, i) {
            let quoted = i > 0 && chars[i - 1] == '"';
            let end = path_end(&chars, after_root, quoted);
            let body: String = chars[after_root..end].iter().collect();
            out.push_str(&start_root);
            if !body.trim_matches(['\\', '/']).is_empty() {
                out.push_str(&replacement(&body, &sep));
            }
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// A path starting at `i`: its root as written (`H:\`, `\\?\H:\`, `/`), where the rest starts, and its separator.
fn path_start(c: &[char], i: usize) -> Option<(String, usize, String)> {
    let prev_ok = i == 0 || !(c[i - 1].is_alphanumeric() || c[i - 1] == '_' || c[i - 1] == '/' || c[i - 1] == '\\');
    if !prev_ok {
        return None;
    }
    // \\?\H:\ (and Debug-escaped \\\\?\\H:\\).
    let mut j = i;
    while j < c.len() && c[j] == '\\' {
        j += 1;
    }
    if j > i && j < c.len() && c[j] == '?' {
        let mut k = j + 1;
        while k < c.len() && c[k] == '\\' {
            k += 1;
        }
        if k + 2 < c.len() && c[k].is_ascii_alphabetic() && c[k + 1] == ':' && (c[k + 2] == '\\' || c[k + 2] == '/') {
            let mut end = k + 2;
            while end < c.len() && (c[end] == '\\' || c[end] == '/') {
                end += 1;
            }
            return Some((c[i..end].iter().collect(), end, c[k + 2..end].iter().collect()));
        }
        return None;
    }
    // H:\ or H:/
    if i + 2 < c.len() && c[i].is_ascii_alphabetic() && c[i + 1] == ':' && (c[i + 2] == '\\' || c[i + 2] == '/') {
        let mut end = i + 2;
        while end < c.len() && (c[end] == '\\' || c[end] == '/') {
            end += 1;
        }
        // "H:\" alone is just the drive.
        return (end < c.len() && is_name_char(c[end])).then(|| (c[i..end].iter().collect(), end, c[i + 2..end].iter().collect()));
    }
    // /something (a Unix path): needs a name right after the slash.
    if c[i] == '/' && i + 1 < c.len() && is_name_char(c[i + 1]) {
        return Some(("/".into(), i + 1, "/".into()));
    }
    None
}

fn is_name_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | '[' | '(' | '!' | '#' | '@' | '~' | '$' | '%' | '&' | '+')
}

/// Where the path ends. Paths may hold spaces, so a plain space doesn't end one; the end of a quote, the next
/// `field=`, or punctuation that follows paths in messages (`: `, `, `, `)`) does.
fn path_end(c: &[char], from: usize, quoted: bool) -> usize {
    let mut j = from;
    while j < c.len() {
        let ch = c[j];
        if ch == '"' || ch == '\n' || ch == '\r' || ch == '\t' {
            return j;
        }
        if quoted {
            j += 1;
            continue;
        }
        if ch == '\'' || ch == ')' || ch == ']' || ch == '>' || ch == '|' {
            return j;
        }
        if (ch == ':' || ch == ',' || ch == ';') && c.get(j + 1).is_none_or(|n| n.is_whitespace()) {
            return j;
        }
        if ch == ' ' {
            // " key=" starts the next tracing field; " (" starts a remark.
            let mut k = j + 1;
            while k < c.len() && (c[k].is_ascii_alphanumeric() || c[k] == '_' || c[k] == '.') {
                k += 1;
            }
            if (k > j + 1 && k < c.len() && c[k] == '=') || c.get(j + 1) == Some(&'(') || c.get(j + 1) == Some(&'-') {
                return j;
            }
            // Two spaces, or a space at the end: not part of a name.
            if c.get(j + 1).is_none_or(|n| n.is_whitespace()) {
                return j;
            }
            // The path goes on only if the next word still looks like part of it: it has a separator in it
            // ("My Pictures\cat.png") or ends in an extension ("cat 2.png"). Otherwise it's the message again.
            let word_end = (j + 1..c.len()).find(|&k| c[k].is_whitespace()).unwrap_or(c.len());
            let word: String = c[j + 1..word_end].iter().collect();
            let word = word.trim_end_matches([':', ',', ';', '.', ')', '"', '\'']);
            let has_sep = word.contains(['\\', '/']);
            let has_ext = word
                .rsplit_once('.')
                .is_some_and(|(stem, ext)| !stem.is_empty() && (1..=8).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()));
            if !has_sep && !has_ext {
                return j;
            }
        }
        j += 1;
    }
    c.len()
}

/// `path\to\file.ext` (or `path\to\folder` without an extension), with `sep`.
fn replacement(body: &str, sep: &str) -> String {
    let last = body.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or_default();
    let ext = last
        .rsplit_once('.')
        .filter(|(stem, ext)| !stem.is_empty() && (1..=8).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|(_, ext)| ext.to_ascii_lowercase());
    let depth = body.trim_matches(['\\', '/']).split(['\\', '/']).filter(|p| !p.is_empty()).count();
    let leaf = match ext {
        Some(ext) => format!("file.{ext}"),
        None => "folder".to_owned(),
    };
    if depth <= 1 {
        leaf
    } else {
        format!("path{sep}to{sep}{leaf}")
    }
}

#[cfg(test)]
mod tests {
    use super::anonymize;

    #[test]
    fn hides_paths() {
        assert_eq!(
            anonymize(r#"DEBUG yuva: Opened path=H:\home\yama\Pictures\cat 2.png size=10"#),
            r#"DEBUG yuva: Opened path=H:\path\to\file.png size=10"#
        );
        assert_eq!(anonymize(r#"file="C:\\Users\\yama\\a b.JPG" x=1"#), r#"file="C:\\path\\to\\file.jpg" x=1"#);
        assert_eq!(anonymize("dir=/run/media/yama/Data/Music next"), "dir=/path/to/folder next");
        assert_eq!(anonymize("Couldn't open /home/yama/x.webm: No such file"), "Couldn't open /path/to/file.webm: No such file");
        assert_eq!(anonymize(r"moved \\?\H:\a\b.mp4 away"), r"moved \\?\H:\path\to\file.mp4 away");
        assert_eq!(anonymize("drive H:\\ is fine"), "drive H:\\ is fine");
        assert_eq!(anonymize("https://example.com/x and 1/2 and Up/Down"), "https://example.com/x and 1/2 and Up/Down");
        assert_eq!(anonymize("log_directory=/home/yama/.local/state/yuva/logs"), "log_directory=/path/to/folder");
    }
}
