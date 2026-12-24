pub fn whole_kilos(grams: i64) -> Result<i64, &'static str> {
    if grams <= 0 {
        return Err("ValueError");
    }
    Ok((grams + 999) / 1000)
}
