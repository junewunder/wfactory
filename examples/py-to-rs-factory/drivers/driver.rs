use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsFd;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::exchange::{Exchanged, escaped, read_input};

pub trait Given<'a>: Sized {
    fn given(value: &'a Exchanged) -> Option<Self>;
}

pub trait Answer {
    fn said(&self) -> String;
}

macro_rules! whole_numbers {
    ($($whole:ty)*) => {$(
        impl Given<'_> for $whole {
            fn given(value: &Exchanged) -> Option<$whole> {
                match value {
                    Exchanged::Whole(digits) => digits.parse().ok(),
                    _ => None,
                }
            }
        }

        impl Answer for $whole {
            fn said(&self) -> String {
                Exchanged::Whole(self.to_string()).written()
            }
        }
    )*};
}

whole_numbers!(i8 i16 i32 i64 i128 isize u8 u16 u32 u64 u128 usize);

impl<'a> Given<'a> for &'a str {
    fn given(value: &'a Exchanged) -> Option<&'a str> {
        match value {
            Exchanged::Text(text) => Some(text),
            _ => None,
        }
    }
}

impl Given<'_> for String {
    fn given(value: &Exchanged) -> Option<String> {
        <&str>::given(value).map(String::from)
    }
}

impl Given<'_> for f64 {
    fn given(value: &Exchanged) -> Option<f64> {
        match value {
            Exchanged::Real(real) => Some(*real),
            _ => None,
        }
    }
}

impl Given<'_> for bool {
    fn given(value: &Exchanged) -> Option<bool> {
        match value {
            Exchanged::Truth(truth) => Some(*truth),
            _ => None,
        }
    }
}

impl<'a, T: Given<'a>> Given<'a> for Option<T> {
    fn given(value: &'a Exchanged) -> Option<Option<T>> {
        match value {
            Exchanged::Nothing => Some(None),
            _ => T::given(value).map(Some),
        }
    }
}

impl Answer for &str {
    fn said(&self) -> String {
        Exchanged::Text(String::from(*self)).written()
    }
}

impl Answer for String {
    fn said(&self) -> String {
        self.as_str().said()
    }
}

impl Answer for f64 {
    fn said(&self) -> String {
        Exchanged::Real(*self).written()
    }
}

impl Answer for bool {
    fn said(&self) -> String {
        Exchanged::Truth(*self).written()
    }
}

impl Answer for () {
    fn said(&self) -> String {
        Exchanged::Nothing.written()
    }
}

impl<T: Answer> Answer for Option<T> {
    fn said(&self) -> String {
        self.as_ref()
            .map_or_else(|| Exchanged::Nothing.written(), T::said)
    }
}

impl<T: Answer> Answer for Result<T, &'static str> {
    fn said(&self) -> String {
        match self {
            Ok(answer) => answer.said(),
            Err(exception) => format!("raises {}", escaped(exception)),
        }
    }
}

pub fn taken<'a, T: Given<'a>>(value: &'a Exchanged) -> Result<T, String> {
    T::given(value).ok_or_else(|| {
        format!(
            "cannot take {} as {}",
            value.written(),
            std::any::type_name::<T>()
        )
    })
}

pub fn answer_each_input(ask: impl Fn(&[Exchanged]) -> Result<String, String>) {
    let stdin = std::io::stdin().as_fd().try_clone_to_owned().unwrap();
    let channel = File::from(stdin);
    let mut answers = channel.try_clone().unwrap();
    answers.write_all(b"ready\n").unwrap();
    for line in BufReader::new(channel).lines() {
        let input = read_input(&line.unwrap()).unwrap();
        let answer = match catch_unwind(AssertUnwindSafe(|| ask(&input))) {
            Ok(Ok(answer) | Err(answer)) => answer,
            Err(panic) => {
                let message = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied());
                format!("panics {}", escaped(message.unwrap_or_default()))
            }
        };
        answers.write_all(format!("{answer}\n").as_bytes()).unwrap();
    }
}
