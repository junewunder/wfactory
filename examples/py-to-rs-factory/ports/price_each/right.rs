pub fn price_each(total: f64, count: i64) -> Result<f64, &'static str> {
    if count == 0 {
        return Err("ZeroDivisionError");
    }
    Ok(to_two_places(total / count as f64))
}

fn to_two_places(price: f64) -> f64 {
    format!("{price:.2}").parse().unwrap()
}
