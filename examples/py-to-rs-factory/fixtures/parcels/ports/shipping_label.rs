pub fn shipping_label(grams: i64, zone: i64) -> Result<String, &'static str> {
    let kilos = whole_kilos(grams)?;
    Ok(format!("{kilos} kg, {}p", quote_pence(grams, zone)?))
}

fn quote_pence(grams: i64, zone: i64) -> Result<i64, &'static str> {
    if !(0..=3).contains(&zone) {
        return Err("LookupError");
    }
    let kilos = whole_kilos(grams)?;
    if kilos > 30 {
        return Err("TooHeavy");
    }
    Ok(250 + (120 + 35 * zone) * kilos)
}

fn whole_kilos(grams: i64) -> Result<i64, &'static str> {
    if grams <= 0 {
        return Err("ValueError");
    }
    Ok((grams + 999) / 1000)
}
