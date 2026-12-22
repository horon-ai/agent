//! What the keys typed so far mean.
//!
//! A command is read from the start on every key. It is a handful of
//! characters, and no half-read state can survive a key that ended it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Command {
    /// `None` when no count was typed, which `G` and `J` tell from one.
    pub count: Option<usize>,
    pub verb: Verb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verb {
    Move(Motion),
    /// `d`, `c`, `y`, `<` or `>`; over a selection also `~`, `u`, `U`, `J`, `p`, `P`.
    Operate(char, Target),
    Replace(char),
    /// Select a text object.
    Select(Object),
    Plain(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Target {
    Motion(Motion),
    /// The operator typed twice.
    Lines,
    Object(Object),
    /// The selection, or the whole lines it touches.
    Selection {
        lines: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Object {
    pub around: bool,
    pub kind: char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Motion {
    Key(char),
    /// `gg`.
    Top,
    /// `f`, `F`, `t` or `T`, and the character it looks for.
    Find(char, char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parsed {
    Ready(Command),
    /// The start of a command.
    More,
    Unknown,
}

/// The largest count that is read; no draft has more of anything.
const MAX_COUNT: usize = 9_999;

pub(super) fn parse(keys: &[char], visual: bool) -> Parsed {
    let mut reader = Reader { keys, at: 0 };
    let read = if visual { reader.visual() } else { reader.normal() };
    match read {
        Ok(command) => Parsed::Ready(command),
        Err(Stop::More) => Parsed::More,
        Err(Stop::Unknown) => Parsed::Unknown,
    }
}

enum Stop {
    More,
    Unknown,
}

struct Reader<'a> {
    keys: &'a [char],
    at: usize,
}

impl Reader<'_> {
    fn next(&mut self) -> Result<char, Stop> {
        let key = self.keys.get(self.at).copied().ok_or(Stop::More)?;
        self.at += 1;
        Ok(key)
    }

    /// A count, where `0` alone is the motion to the start of the line.
    fn count(&mut self) -> Option<usize> {
        let mut count = None;
        while let Some(digit) = self.keys.get(self.at).and_then(|key| key.to_digit(10)) {
            if digit == 0 && count.is_none() {
                break;
            }
            count = Some((count.unwrap_or(0) * 10 + digit as usize).min(MAX_COUNT));
            self.at += 1;
        }
        count
    }

    fn normal(&mut self) -> Result<Command, Stop> {
        let mut count = self.count();
        let key = self.next()?;
        let verb = match key {
            'd' | 'c' | 'y' | '<' | '>' => {
                if let Some(inner) = self.count() {
                    count = Some((count.unwrap_or(1) * inner).min(MAX_COUNT));
                }
                let target = match self.next()? {
                    again if again == key => Target::Lines,
                    around @ ('i' | 'a') => Target::Object(self.object(around)?),
                    motion => Target::Motion(self.motion(motion)?),
                };
                Verb::Operate(key, target)
            }
            'x' => Verb::Operate('d', Target::Motion(Motion::Key('l'))),
            'X' => Verb::Operate('d', Target::Motion(Motion::Key('h'))),
            'D' => Verb::Operate('d', Target::Motion(Motion::Key('$'))),
            'C' => Verb::Operate('c', Target::Motion(Motion::Key('$'))),
            's' => Verb::Operate('c', Target::Motion(Motion::Key('l'))),
            'S' => Verb::Operate('c', Target::Lines),
            'Y' => Verb::Operate('y', Target::Lines),
            'r' => Verb::Replace(self.next()?),
            'p' | 'P' | 'J' | '~' | 'u' | '.' | 'i' | 'a' | 'I' | 'A' | 'o' | 'O' | 'v' | 'V' => Verb::Plain(key),
            motion => Verb::Move(self.motion(motion)?),
        };
        Ok(Command { count, verb })
    }

    fn visual(&mut self) -> Result<Command, Stop> {
        let count = self.count();
        let key = self.next()?;
        let over = |operator, lines| Verb::Operate(operator, Target::Selection { lines });
        let verb = match key {
            'd' | 'x' => over('d', false),
            'c' | 's' => over('c', false),
            'y' | '<' | '>' | '~' | 'u' | 'U' | 'J' | 'p' | 'P' => over(key, false),
            'D' | 'X' => over('d', true),
            'C' | 'S' | 'R' => over('c', true),
            'Y' => over('y', true),
            'r' => Verb::Replace(self.next()?),
            'i' | 'a' => Verb::Select(self.object(key)?),
            'v' | 'V' | 'o' => Verb::Plain(key),
            motion => Verb::Move(self.motion(motion)?),
        };
        Ok(Command { count, verb })
    }

    fn motion(&mut self, key: char) -> Result<Motion, Stop> {
        match key {
            'h' | 'j' | 'k' | 'l' | ' ' | 'w' | 'W' | 'b' | 'B' | 'e' | 'E' | '0' | '^' | '$' | 'G' | '{' | '}'
            | '%' | ';' | ',' => Ok(Motion::Key(key)),
            'g' => match self.next()? {
                'g' => Ok(Motion::Top),
                _ => Err(Stop::Unknown),
            },
            'f' | 'F' | 't' | 'T' => Ok(Motion::Find(key, self.next()?)),
            _ => Err(Stop::Unknown),
        }
    }

    fn object(&mut self, around: char) -> Result<Object, Stop> {
        let kind = match self.next()? {
            'b' | '(' | ')' => '(',
            'B' | '{' | '}' => '{',
            '[' | ']' => '[',
            '<' | '>' => '<',
            kind @ ('w' | 'W' | '"' | '\'' | '`') => kind,
            _ => return Err(Stop::Unknown),
        };
        Ok(Object {
            around: around == 'a',
            kind,
        })
    }
}
