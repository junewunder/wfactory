pub fn is_light(grams: i64, limit: Option<i64>) -> bool {
    grams < limit.unwrap_or(1000)
}
