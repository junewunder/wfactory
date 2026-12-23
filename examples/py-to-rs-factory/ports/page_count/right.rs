pub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {
    if per_page == 0 {
        return Err("ZeroDivisionError");
    }
    let (items, per_page) = (i128::from(items), i128::from(per_page));
    let filled = items + per_page - 1;
    let toward_zero = filled / per_page;
    let below_zero = (filled < 0) != (per_page < 0);
    if below_zero && filled % per_page != 0 {
        Ok(toward_zero - 1)
    } else {
        Ok(toward_zero)
    }
}
