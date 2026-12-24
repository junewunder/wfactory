pub fn page_count(items: i64, per_page: i64) -> Result<i128, &'static str> {
    if per_page == 0 {
        return Err("ZeroDivisionError");
    }
    let (items, per_page) = (i128::from(items), i128::from(per_page));
    Ok((items + per_page - 1) / per_page)
}
