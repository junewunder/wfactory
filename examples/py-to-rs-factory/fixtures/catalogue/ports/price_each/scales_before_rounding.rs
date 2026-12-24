pub fn price_each(total: f64, count: i64) -> Result<f64, &'static str> {
    if count == 0 {
        return Err("ZeroDivisionError");
    }
    Ok((total / count as f64 * 100.0).round_ties_even() / 100.0)
}
