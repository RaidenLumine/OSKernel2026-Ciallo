//! apps/shell/src/line.rs
//!
//! The shell's syntax: how a line of typed bytes becomes a command, its
//! argument, and a redirection.
//!
//! ## Why the syntax is a module and not a loop
//!
//! The kernel hands a program the bytes a keyboard sent and nothing more.  What
//! turns those bytes into words is a language, and a language is a program's
//! decision: this crate is where the decision lives, which is the same reason
//! the layout table that turns scancodes into characters lives here.
//!
//! It is a separate file, compiled for the host as well as the machine, because
//! the interesting behaviour is a parser and a parser is testable without a
//! boot.  The shell's commands need a keyboard, a filesystem and ring 3; its
//! syntax needs an array of bytes.  Keeping the two apart is what lets the
//! syntax have tests that run in a second.
//!
//! ## The language, in full
//!
//! - The command is the first word.  Its argument is **everything after the
//!   first unquoted run of spaces**, which is why `cat /a b` names the file `/a
//!   b`: this shell's commands take one argument, and spaces inside it were
//!   never the problem.
//! - A `"` starts and ends a quoted run.  Inside one, every byte is itself: a
//!   space is a space and a `>` is a character.  That is the whole of what
//!   quoting adds, and it is additive: `cat /a b` and `cat "/a b"` reach the
//!   same file.
//! - Outside quotes, `>` starts a redirection, and its path is the rest of the
//!   line, dequoted.  `>>` appends instead of truncating.
//! - There is no escape character, so a path cannot contain a `"`.  That is a
//!   limit of the language and not of the filesystem, and it is written here
//!   rather than discovered later: `"` is the one byte the syntax spends.
//! - A quoted run that never closes is an error, never a guess.  The two
//!   readings of such a line (take the rest, or stop at the quote) name
//!   different files and neither is the one the typist can check.
//!
//! ## The defect this replaced
//!
//! The parser before this one scanned for `>` with no notion of quotes, so
//! `echo "a > b"` was read as a command writing `b"` into a file, and the `a`
//! was lost.  A quote that changes nothing would be a syntax, not a fix, which
//! is why the gate types exactly that line.

/// The longest a dequoted line may be, in bytes.
///
/// One line's worth, because dequoting only ever removes bytes: what it writes
/// cannot come out longer than the line it read, and a buffer that could not
/// hold the line would be a limit the language does not have.
pub const WORDS_BYTES: usize = 96;

/// What a line can say that this syntax cannot read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A quoted run that never closed.
    Unterminated,
    /// A `>` with no path after it.
    EmptyRedirect,
    /// A dequoted run longer than the buffer it was read into.
    TooLong,
}

impl Error {
    /// The line the shell prints for this error, without its newline.
    ///
    /// The text names what is wrong and not where: a shell that said "column
    /// 14" would be one whose message a typist has to map back onto a line the
    /// terminal already echoed.
    pub fn message(self) -> &'static [u8] {
        match self {
            Self::Unterminated => b"shell: unterminated quote",
            Self::EmptyRedirect => b"shell: > needs a path",
            Self::TooLong => b"shell: line too long",
        }
    }
}

/// One line, parsed: where each piece is in the buffers the caller supplied.
///
/// Ranges and not slices, so the parse borrows nothing: the caller owns the
/// buffers holding the dequoted bytes, and a parser returning references into
/// them would tie three lifetimes together to say what three numbers already
/// say.
///
/// An empty range is a piece the line did not have: `> /tmp/x` alone has no
/// command, and `help` alone has no argument.
#[derive(Debug, PartialEq, Eq)]
pub struct Parsed {
    /// The command, dequoted, as a range into the words buffer.
    pub command: core::ops::Range<usize>,
    /// The argument, dequoted, as a range into the words buffer.
    pub argument: core::ops::Range<usize>,
    /// The redirection's path, dequoted, as a range into the path buffer.
    pub path: core::ops::Range<usize>,
    /// Whether a redirection was named at all.
    pub redirected: bool,
    /// Whether that redirection appends rather than truncates.
    pub append: bool,
}

/// The first `needle` the line does not quote.
///
/// A quoted run is walked over whole, which is what makes `echo "a > b"` a line
/// with no redirection in it: the `>` is inside the quotes, so no unquoted one
/// exists and the caller is told nothing was found.
///
/// An unterminated quote ends the search with `None`, and deliberately: nothing
/// after an opening quote is outside it, so a `>` beyond that point is quoted
/// by the same rule that quotes everything else there.  Such a line is refused
/// by [`parse`], which is where "this line has no reading" belongs.
pub fn find(line: &[u8], needle: u8) -> Option<usize> {
    let mut at = 0;
    while at < line.len() {
        if line[at] == b'"' {
            at += 1;
            while at < line.len() && line[at] != b'"' {
                at += 1;
            }
            if at >= line.len() {
                return None;
            }
            at += 1;
            continue;
        }
        if line[at] == needle {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// Read one line into its three pieces.
///
/// `words` receives the command and then the argument, back to back; `path`
/// receives the redirection's path.  Both are the caller's, because a `no_std`
/// shell has no allocator and a line's lifetime is one iteration of the command
/// loop.
pub fn parse(line: &[u8], words: &mut [u8], path: &mut [u8]) -> Result<Parsed, Error> {
    // The redirection first, because it changes where a command's output goes
    // and because the command line is what remains once its bytes are out.  A
    // `>` inside quotes is not here at all: `find` skips quoted runs.
    let mut redirected = false;
    let mut append = false;
    let mut path_length = 0;
    let mut command_line = line;
    if let Some(at) = find(line, b'>') {
        redirected = true;
        append = at + 1 < line.len() && line[at + 1] == b'>';
        let mut start = if append { at + 2 } else { at + 1 };
        while start < line.len() && line[start] == b' ' {
            start += 1;
        }
        // The rest of the line, like a command's argument: one path, and a
        // space inside it was never ambiguous here because this shell has no
        // second command to append after one.
        path_length = dequote(&line[start..], path, 0)?;
        if path_length == 0 {
            return Err(Error::EmptyRedirect);
        }
        let mut end = at;
        while end > 0 && line[end - 1] == b' ' {
            end -= 1;
        }
        command_line = &line[..end];
    }

    // The command, and then the rest of the line as its one argument.  The run
    // of spaces after the command is skipped rather than passed on: a command
    // that received it would see a leading blank it never asked for, which is
    // the behaviour the split at the first run of spaces already had.
    let command_end = find(command_line, b' ').unwrap_or(command_line.len());
    let command_length = dequote(&command_line[..command_end], words, 0)?;
    let mut argument_at = command_end;
    while argument_at < command_line.len() && command_line[argument_at] == b' ' {
        argument_at += 1;
    }
    let argument_end = dequote(&command_line[argument_at..], words, command_length)?;

    Ok(Parsed {
        command: 0..command_length,
        argument: command_length..argument_end,
        path: 0..path_length,
        redirected,
        append,
    })
}

/// Copy a run into `out` starting at `at`, without its quotes, answering where
/// the copied bytes end.
///
/// The end and not a length: two runs share one buffer, and the second one's
/// start is the first one's end.
fn dequote(run: &[u8], out: &mut [u8], at: usize) -> Result<usize, Error> {
    let mut written = at;
    let mut cursor = 0;
    while cursor < run.len() {
        if run[cursor] == b'"' {
            cursor += 1;
            while cursor < run.len() && run[cursor] != b'"' {
                written = push(out, written, run[cursor])?;
                cursor += 1;
            }
            if cursor >= run.len() {
                return Err(Error::Unterminated);
            }
            cursor += 1;
            continue;
        }
        written = push(out, written, run[cursor])?;
        cursor += 1;
    }
    Ok(written)
}

/// One byte into a bounded buffer, answering the next free position.
fn push(out: &mut [u8], at: usize, byte: u8) -> Result<usize, Error> {
    if at >= out.len() {
        return Err(Error::TooLong);
    }
    out[at] = byte;
    Ok(at + 1)
}

#[cfg(test)]
mod tests {
    use super::Error;
    use super::Parsed;
    use super::WORDS_BYTES;
    use super::find;
    use super::parse;

    /// A path buffer, wide enough that no test here is about its size.
    const PATH_BYTES: usize = 256;

    /// Parse a line, answering its pieces as text.
    ///
    /// The buffers die with this function, so the answer is assembled as
    /// `String`s: a test that compared ranges into a dead buffer would be
    /// asserting nothing about the bytes.
    fn parsed(line: &[u8]) -> Result<(String, String, String, bool, bool), Error> {
        let mut words = [0u8; WORDS_BYTES];
        let mut path = [0u8; PATH_BYTES];
        let parsed = parse(line, &mut words, &mut path)?;
        let text = |buffer: &[u8], range: core::ops::Range<usize>| {
            String::from_utf8(buffer[range].to_vec()).expect("ascii in, ascii out")
        };
        Ok((
            text(&words, parsed.command.clone()),
            text(&words, parsed.argument.clone()),
            text(&path, parsed.path.clone()),
            parsed.redirected,
            parsed.append,
        ))
    }

    /// A line with no redirection.
    fn plain(command: &str, argument: &str) -> (String, String, String, bool, bool) {
        (
            command.to_string(),
            argument.to_string(),
            String::new(),
            false,
            false,
        )
    }

    /// A plain line: a command, one space, an argument.
    #[test]
    fn a_plain_line_is_a_command_and_its_rest() {
        assert_eq!(
            parsed(b"cat /greeting.txt").expect("nothing to refuse"),
            plain("cat", "/greeting.txt")
        );
        assert_eq!(
            parsed(b"help").expect("nothing to refuse"),
            plain("help", "")
        );
    }

    /// The argument keeps its interior spaces, which is what the old split at
    /// the first run of spaces already did.
    ///
    /// The two spaces after `echo` are one separator; the ones inside the
    /// argument are the argument's, and this is the assertion that quoting
    /// stays **additive**: it does not reinterpret a line that already worked.
    #[test]
    fn the_argument_is_everything_after_the_first_run_of_spaces() {
        assert_eq!(
            parsed(b"echo  a  b ").expect("nothing to refuse"),
            plain("echo", "a  b ")
        );
        assert_eq!(
            parsed(b"cat /tmp/a b").expect("nothing to refuse"),
            plain("cat", "/tmp/a b")
        );
    }

    /// A quoted run loses its quotes and keeps every other byte.
    #[test]
    fn a_quoted_run_loses_its_quotes_and_keeps_its_bytes() {
        assert_eq!(
            parsed(b"cat \"/tmp/a b\"").expect("one closed run"),
            plain("cat", "/tmp/a b")
        );
        // The quoted form and the unquoted one reach the same argument, which
        // is what makes quoting additive rather than a second language.
        assert_eq!(
            parsed(b"cat /tmp/a b").expect("nothing to refuse"),
            plain("cat", "/tmp/a b")
        );
        assert_eq!(
            parsed(b"echo a\"  \"b").expect("quotes in the middle"),
            plain("echo", "a  b")
        );
    }

    /// An unterminated quote is an error, not the rest of the line.
    ///
    /// Both readings are plausible and they name different files, which is why
    /// neither is taken.  A shell that guessed would create a file whose name
    /// the typist cannot see on the line they typed.
    #[test]
    fn an_unterminated_quote_is_refused() {
        assert_eq!(parsed(b"cat \"a b").err(), Some(Error::Unterminated));
        assert_eq!(parsed(b"\"").err(), Some(Error::Unterminated));
        assert_eq!(parsed(b"echo a > \"x").err(), Some(Error::Unterminated));
    }

    /// A `>` inside quotes is a character, and one outside is an operator.
    ///
    /// This is the assertion the typed gate line rests on.  Measured against
    /// the parser this module replaced: it scanned for `>` with no notion of
    /// quotes, so `echo "a > b"` was read as a command writing `b"` into a file
    /// and the `a` was lost.
    #[test]
    fn a_quoted_redirect_is_a_character() {
        assert_eq!(find(b"echo \"a > b\"", b'>'), None);
        assert_eq!(find(b"echo a > b", b'>'), Some(7));
        assert_eq!(
            parsed(b"echo \"a > b\"").expect("nothing to refuse"),
            plain("echo", "a > b")
        );
    }

    /// A redirection's path is dequoted, so a space in it survives.
    #[test]
    fn a_quoted_redirect_path_keeps_its_space() {
        let mut words = [0u8; WORDS_BYTES];
        let mut path = [0u8; PATH_BYTES];
        let parsed = parse(b"echo hi > \"/tmp/q u\"", &mut words, &mut path).expect("one path");
        assert_eq!(&words[parsed.command], b"echo");
        assert_eq!(&words[parsed.argument], b"hi");
        assert_eq!(&path[parsed.path], b"/tmp/q u");
        assert!(parsed.redirected);
        assert!(!parsed.append);
    }

    /// `>>` appends, and the path starts after both bytes.
    #[test]
    fn a_double_redirect_appends() {
        let mut words = [0u8; WORDS_BYTES];
        let mut path = [0u8; PATH_BYTES];
        let parsed = parse(b"cat a >> b", &mut words, &mut path).expect("one path");
        assert_eq!(&words[parsed.command], b"cat");
        assert_eq!(&words[parsed.argument], b"a");
        assert_eq!(&path[parsed.path], b"b");
        assert!(parsed.redirected);
        assert!(parsed.append);
    }

    /// A `>` with no path is refused rather than read as an empty name.
    #[test]
    fn a_redirect_needs_a_path() {
        let mut words = [0u8; WORDS_BYTES];
        let mut path = [0u8; PATH_BYTES];
        assert_eq!(
            parse(b"echo hi >", &mut words, &mut path).err(),
            Some(Error::EmptyRedirect)
        );
        assert_eq!(
            parse(b"echo hi >  ", &mut words, &mut path).err(),
            Some(Error::EmptyRedirect)
        );
    }

    /// A line with only a redirection has no command, and says so by having an
    /// empty range rather than by naming one.
    #[test]
    fn a_line_with_only_a_redirect_has_no_command() {
        let mut words = [0u8; WORDS_BYTES];
        let mut path = [0u8; PATH_BYTES];
        let parsed = parse(b"> /tmp/x", &mut words, &mut path).expect("one path");
        assert!(parsed.command.is_empty());
        assert!(parsed.argument.is_empty());
        assert_eq!(&path[parsed.path], b"/tmp/x");
        assert!(parsed.redirected);
    }

    /// A line that does not fit is refused rather than truncated.
    #[test]
    fn a_line_that_does_not_fit_is_refused() {
        let mut words = [0u8; 4];
        let mut path = [0u8; PATH_BYTES];
        assert_eq!(
            parse(b"abcd e", &mut words, &mut path).err(),
            Some(Error::TooLong)
        );
    }

    /// The parse borrows nothing, which is what lets a caller reuse one buffer
    /// for every line it reads.
    #[test]
    fn the_answer_is_ranges_and_not_references() {
        let parsed: Parsed = {
            let mut words = [0u8; WORDS_BYTES];
            let mut path = [0u8; PATH_BYTES];
            parse(b"ls /tmp", &mut words, &mut path).expect("nothing to refuse")
        };
        // The buffers above are gone; the ranges still name what they said.
        assert_eq!(parsed.command, 0..2);
        assert_eq!(parsed.argument, 2..6);
    }
}
