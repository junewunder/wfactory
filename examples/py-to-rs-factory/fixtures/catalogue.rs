use super::Value::{Real, Text, Whole};
use super::{Function, Library, Port, Ports, Waived, Wrong};

pub const PACKAGE: &str = "catalogue";
pub const SOURCES: &str = "src";

pub const CATALOGUE: Library = Library {
    name: PACKAGE,
    package: "src/catalogue",
    ports: "ports",
    files: &[
        ("py-to-rs.toml", include_str!("catalogue/py-to-rs.toml")),
        (
            "src/catalogue/__init__.py",
            include_str!("catalogue/src/catalogue/__init__.py"),
        ),
        (
            "src/catalogue/text_key.py",
            include_str!("catalogue/src/catalogue/text_key.py"),
        ),
        (
            "src/catalogue/page_count.py",
            include_str!("catalogue/src/catalogue/page_count.py"),
        ),
        (
            "src/catalogue/price_each.py",
            include_str!("catalogue/src/catalogue/price_each.py"),
        ),
        (
            "src/catalogue/duration_seconds.py",
            include_str!("catalogue/src/catalogue/duration_seconds.py"),
        ),
        (
            "src/catalogue/cost_per_page.py",
            include_str!("catalogue/src/catalogue/cost_per_page.py"),
        ),
        (
            "src/catalogue/days_since.py",
            include_str!("catalogue/src/catalogue/days_since.py"),
        ),
    ],
    right: &[
        (
            "catalogue.text_key:text_key",
            include_str!("catalogue/ports/text_key/right.rs"),
        ),
        (
            "catalogue.page_count:page_count",
            include_str!("catalogue/ports/page_count/right.rs"),
        ),
        (
            "catalogue.price_each:price_each",
            include_str!("catalogue/ports/price_each/right.rs"),
        ),
        (
            "catalogue.duration_seconds:duration_seconds",
            include_str!("catalogue/ports/duration_seconds/right.rs"),
        ),
        (
            "catalogue.cost_per_page:cost_per_page",
            include_str!("catalogue/ports/cost_per_page/right.rs"),
        ),
    ],
    waived: &[
        Waived {
            name: "catalogue.days_since:days_since",
            words: "it reads the clock",
        },
        Waived {
            name: "catalogue.duration_seconds:PARTS",
            words: "only duration_seconds reads the pattern",
        },
    ],
};

pub const FUNCTIONS: [Function; 6] = [
    Function {
        name: "text_key",
        source: include_str!("catalogue/src/catalogue/text_key.py"),
        ports: Some(Ports {
            signature: "pub fn text_key(text: &str) -> String",
            right: &[Port {
                name: "right",
                code: include_str!("catalogue/ports/text_key/right.rs"),
            }],
            wrong: &[
                Wrong {
                    port: Port {
                        name: "keeps vowel signs",
                        code: include_str!("catalogue/ports/text_key/keeps_vowel_signs.rs"),
                    },
                    mistake: "It asks char::is_alphanumeric, which also counts combining vowel signs that str.isalnum leaves out.",
                    shown_by: &[Text("हिन्दी")],
                },
                Wrong {
                    port: Port {
                        name: "lowers each letter alone",
                        code: include_str!("catalogue/ports/text_key/lowers_each_letter_alone.rs"),
                    },
                    mistake: "It lower-cases one letter at a time, so a capital sigma that ends a word does not become a final sigma.",
                    shown_by: &[Text("ΟΔΟΣ")],
                },
            ],
            ordinary: &[
                &[Text("Hello, World!")],
                &[Text("Chapter 12, part 3b")],
                &[Text("snake_case")],
                &[Text("Ångström Café")],
                &[Text("  ")],
            ],
            edges: &[
                &[Text("")],
                &[Text("İstanbul")],
                &[Text("Ⓐ ² ½ Ⅷ")],
                &[Text("line\nline")],
                &[Text("𝔘𝔫𝔦 😀 𐐀")],
            ],
        }),
    },
    Function {
        name: "page_count",
        source: include_str!("catalogue/src/catalogue/page_count.py"),
        ports: Some(Ports {
            signature: "pub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str>",
            right: &[Port {
                name: "right",
                code: include_str!("catalogue/ports/page_count/right.rs"),
            }],
            wrong: &[
                Wrong {
                    port: Port {
                        name: "divides toward zero",
                        code: include_str!("catalogue/ports/page_count/divides_toward_zero.rs"),
                    },
                    mistake: "It divides with /, which rounds a negative quotient toward zero where // rounds it down.",
                    shown_by: &[Whole(-4), Whole(3)],
                },
                Wrong {
                    port: Port {
                        name: "no pages when none fit",
                        code: include_str!("catalogue/ports/page_count/no_pages_when_none_fit.rs"),
                    },
                    mistake: "It answers 0 for pages that hold nothing instead of raising ZeroDivisionError.",
                    shown_by: &[Whole(7), Whole(0)],
                },
            ],
            ordinary: &[
                &[Whole(7), Whole(2)],
                &[Whole(20), Whole(10)],
                &[Whole(21), Whole(10)],
                &[Whole(1), Whole(50)],
                &[Whole(0), Whole(10)],
            ],
            edges: &[
                &[Whole(-6), Whole(3)],
                &[Whole(7), Whole(-2)],
                &[Whole(i64::MAX), Whole(i64::MAX)],
                &[Whole(i64::MIN), Whole(-1)],
            ],
        }),
    },
    Function {
        name: "price_each",
        source: include_str!("catalogue/src/catalogue/price_each.py"),
        ports: Some(Ports {
            signature: "pub fn price_each(total: f64, count: i64) -> Result<f64, &'static str>",
            right: &[Port {
                name: "right",
                code: include_str!("catalogue/ports/price_each/right.rs"),
            }],
            wrong: &[
                Wrong {
                    port: Port {
                        name: "rounds half up",
                        code: include_str!("catalogue/ports/price_each/rounds_half_up.rs"),
                    },
                    mistake: "It rounds with f64::round, which takes a tie away from zero where round takes it to the even digit.",
                    shown_by: &[Real(1.0), Whole(8)],
                },
                Wrong {
                    port: Port {
                        name: "scales before rounding",
                        code: include_str!("catalogue/ports/price_each/scales_before_rounding.rs"),
                    },
                    mistake: "It multiplies by 100 before rounding, and the product of a price just under a tie lands above it.",
                    shown_by: &[Real(1.115), Whole(1)],
                },
            ],
            ordinary: &[
                &[Real(10.0), Whole(4)],
                &[Real(10.0), Whole(3)],
                &[Real(9.99), Whole(1)],
                &[Real(0.0), Whole(5)],
                &[Real(250.0), Whole(12)],
            ],
            edges: &[
                &[Real(10.0), Whole(0)],
                &[Real(-0.001), Whole(1)],
                &[Real(-1.0), Whole(8)],
                &[Real(f64::NAN), Whole(2)],
                &[Real(f64::INFINITY), Whole(2)],
                &[Real(f64::MAX), Whole(1)],
            ],
        }),
    },
    Function {
        name: "duration_seconds",
        source: include_str!("catalogue/src/catalogue/duration_seconds.py"),
        ports: Some(Ports {
            signature: "pub fn duration_seconds(text: &str) -> Result<i64, &'static str>",
            right: &[Port {
                name: "right",
                code: include_str!("catalogue/ports/duration_seconds/right.rs"),
            }],
            wrong: &[
                Wrong {
                    port: Port {
                        name: "takes a sign",
                        code: include_str!("catalogue/ports/duration_seconds/takes_a_sign.rs"),
                    },
                    mistake: "It leaves the digits to str::parse, which also takes a sign, instead of raising ValueError.",
                    shown_by: &[Text("+5m")],
                },
                Wrong {
                    port: Port {
                        name: "trims only white space",
                        code: include_str!(
                            "catalogue/ports/duration_seconds/trims_only_white_space.rs"
                        ),
                    },
                    mistake: "It trims with str::trim, which keeps the separator characters that str.strip removes, so it raises ValueError.",
                    shown_by: &[Text("\u{1f}5m")],
                },
            ],
            ordinary: &[
                &[Text("1h30m")],
                &[Text("45s")],
                &[Text(" 2h \n")],
                &[Text("1h2m3s")],
                &[Text("soon")],
                &[Text("90")],
            ],
            edges: &[
                &[Text("")],
                &[Text("h")],
                &[Text("30m1h")],
                &[Text("1h2h")],
                &[Text("٣m")],
                &[Text("999999999h999999999m999999999s")],
                &[Text("1000000000s")],
            ],
        }),
    },
    Function {
        name: "cost_per_page",
        source: include_str!("catalogue/src/catalogue/cost_per_page.py"),
        ports: Some(Ports {
            signature: "pub fn cost_per_page(total: f64, items: i64, per_page: i64) -> Result<f64, &'static str>",
            right: &[Port {
                name: "right",
                code: include_str!("catalogue/ports/cost_per_page/right.rs"),
            }],
            wrong: &[
                Wrong {
                    port: Port {
                        name: "rounds half up",
                        code: include_str!("catalogue/ports/cost_per_page/rounds_half_up.rs"),
                    },
                    mistake: "Its own copy of price_each takes a tie away from zero where the library's takes it to the even digit.",
                    shown_by: &[Real(1.0), Whole(80), Whole(10)],
                },
                Wrong {
                    port: Port {
                        name: "free without pages",
                        code: include_str!("catalogue/ports/cost_per_page/free_without_pages.rs"),
                    },
                    mistake: "It answers 0.0 when there are no pages instead of raising the ZeroDivisionError of price_each.",
                    shown_by: &[Real(10.0), Whole(0), Whole(10)],
                },
            ],
            ordinary: &[
                &[Real(10.0), Whole(40), Whole(10)],
                &[Real(10.0), Whole(21), Whole(10)],
                &[Real(4.5), Whole(3), Whole(20)],
                &[Real(0.0), Whole(15), Whole(5)],
            ],
            edges: &[
                &[Real(10.0), Whole(5), Whole(0)],
                &[Real(10.0), Whole(-7), Whole(2)],
                &[Real(f64::NAN), Whole(3), Whole(2)],
            ],
        }),
    },
    Function {
        name: "days_since",
        source: include_str!("catalogue/src/catalogue/days_since.py"),
        ports: None,
    },
];
