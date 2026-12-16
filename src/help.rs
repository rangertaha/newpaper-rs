//! Command-line help that fits 80 columns: clap lays help out on one line
//! per option, however long; this wraps it, continuation lines under the
//! option's description.

use clap::Parser;

/// The width help is wrapped to.
pub const WIDTH: usize = 80;

/// Parses the arguments, printing help, the version and errors wrapped to
/// [`WIDTH`] columns.
pub fn parse<T: Parser, I, A>(args: I) -> T
where
    I: IntoIterator<Item = A>,
    A: Into<std::ffi::OsString> + Clone,
{
    match T::try_parse_from(args) {
        Ok(v) => v,
        Err(e) => {
            let text = wrap(&e.render().to_string(), WIDTH);
            if e.use_stderr() {
                eprint!("{text}");
            } else {
                print!("{text}");
            }
            std::process::exit(e.exit_code());
        }
    }
}

/// Where a line's description starts: after the option and two spaces,
/// or its own indentation for plain text.
fn hang(line: &str) -> usize {
    let lead = line.len() - line.trim_start().len();
    let rest = &line[lead..];
    if rest.starts_with('-') || rest.starts_with('<') || rest.starts_with('[') {
        if let Some(i) = rest.find("  ") {
            let after = &rest[i..];
            let pad = after.len() - after.trim_start().len();
            return lead + i + pad;
        }
    } else if lead > 0
        && let Some(i) = rest.find("  ")
    {
        // A subcommand and its description.
        let after = &rest[i..];
        let pad = after.len() - after.trim_start().len();
        if !rest[..i].contains(' ') {
            return lead + i + pad;
        }
    }
    lead
}

/// Each line longer than `width` broken at spaces, the rest indented to
/// where its description starts.
pub fn wrap(text: &str, width: usize) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for line in text.split_inclusive('\n') {
        let (body, nl) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        if body.chars().count() <= width {
            out.push_str(line);
            continue;
        }
        let mut indent = hang(body);
        // A description column too far right leaves no room: under the
        // line's own indentation plus four, then.
        if indent + 20 > width {
            indent = (body.len() - body.trim_start().len() + 4).min(width / 2);
        }
        let head_len = indent.min(body.len());
        let (head, desc) = body.split_at(head_len);
        let mut cur = head.to_string();
        let mut first = true;
        for w in desc.split(' ').filter(|w| !w.is_empty()) {
            let len = cur.chars().count();
            let fresh =
                len == indent && !first || (first && len == head_len && cur.trim().is_empty());
            if !fresh && len + 1 + w.chars().count() > width && !cur.trim().is_empty() {
                out.push_str(cur.trim_end());
                out.push('\n');
                cur = " ".repeat(indent);
            } else if len > 0 && !cur.ends_with(' ') {
                cur.push(' ');
            }
            cur.push_str(w);
            first = false;
        }
        out.push_str(cur.trim_end());
        out.push_str(nl);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_wrap_under_their_description() {
        let line = "      --server <NAME|URL>  Server to use: a name of `[[servers]]` in the configuration, or a URL [default: the first]\n";
        let w = wrap(line, 80);
        for l in w.lines() {
            assert!(l.chars().count() <= 80, "{l:?}");
        }
        let lines: Vec<&str> = w.lines().collect();
        assert!(lines[0].starts_with("      --server <NAME|URL>  Server to use:"));
        assert!(lines[1].starts_with(&" ".repeat(27)), "{w}");
        assert!(!lines[1].starts_with(&" ".repeat(28)), "{w}");
        assert_eq!(
            w.split_whitespace().count(),
            line.split_whitespace().count()
        );
    }

    #[test]
    fn short_lines_and_commands() {
        assert_eq!(
            wrap("Usage: rnews [OPTIONS]\n", 80),
            "Usage: rnews [OPTIONS]\n"
        );
        let cmd = format!("  topics   {}\n", "word ".repeat(30));
        let w = wrap(&cmd, 80);
        assert!(w.lines().all(|l| l.chars().count() <= 80));
        assert!(w.lines().nth(1).unwrap().starts_with(&" ".repeat(11)));
    }
}
