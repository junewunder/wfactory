use super::{Library, Waived};

pub const PARCELS: Library = Library {
    name: "parcels",
    package: "parcels",
    ports: "rust/ported",
    files: &[
        ("py-to-rs.toml", include_str!("parcels/py-to-rs.toml")),
        ("setup.py", include_str!("parcels/setup.py")),
        (
            "tests/test_weights.py",
            include_str!("parcels/tests/test_weights.py"),
        ),
        (
            "parcels/__init__.py",
            include_str!("parcels/parcels/__init__.py"),
        ),
        (
            "parcels/weights.py",
            include_str!("parcels/parcels/weights.py"),
        ),
        (
            "parcels/rates/__init__.py",
            include_str!("parcels/parcels/rates/__init__.py"),
        ),
        (
            "parcels/rates/quotes.py",
            include_str!("parcels/parcels/rates/quotes.py"),
        ),
    ],
    right: &[
        (
            "parcels.weights:whole_kilos",
            include_str!("parcels/ports/whole_kilos.rs"),
        ),
        (
            "parcels.weights:shipping_label",
            include_str!("parcels/ports/shipping_label.rs"),
        ),
        (
            "parcels.weights:is_light",
            include_str!("parcels/ports/is_light.rs"),
        ),
        (
            "parcels.rates.quotes:quote_pence",
            include_str!("parcels/ports/quote_pence.rs"),
        ),
    ],
    waived: &[
        Waived {
            name: "parcels.rates.quotes:tracking_code",
            words: "a code that is new each time stays in Python",
        },
        Waived {
            name: "parcels.rates.quotes:HEAVIEST_KILOS",
            words: "only quote_pence reads the limit",
        },
        Waived {
            name: "parcels.rates.quotes:TooHeavy",
            words: "a port answers with the name of the exception",
        },
    ],
};
