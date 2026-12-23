use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::{Route, Slug};

pub type Unedited = Box<dyn std::error::Error + Send + Sync>;

pub fn with_route_moved(text: &str, from: &Route, to: &Route) -> Result<Option<String>, Unedited> {
    let mut document: DocumentMut = text.parse()?;
    let from_keys = toml_edit::ser::to_document(from)?;
    let to_keys = toml_edit::ser::to_document(to)?;
    let Some(route) = document
        .get_mut("route")
        .and_then(|routes| listed(routes, from.name()))
    else {
        return Ok(None);
    };
    for (key, _) in from_keys.iter() {
        if !to_keys.contains_key(key) {
            route.remove(key);
        }
    }
    for (key, item) in to_keys.iter() {
        let was = from_keys.get(key).map(Item::to_string);
        if was != Some(item.to_string()) {
            set(route, key, item);
        }
    }
    Ok(Some(document.to_string()))
}

fn listed<'a>(routes: &'a mut Item, name: &Slug) -> Option<&'a mut dyn TableLike> {
    let name = name.to_string();
    let is_named =
        |route: &dyn TableLike| route.get("name").and_then(Item::as_str) == Some(name.as_str());
    match routes {
        Item::ArrayOfTables(tables) => tables
            .iter_mut()
            .find(|table| is_named(*table))
            .map(|table| table as &mut dyn TableLike),
        Item::Value(Value::Array(values)) => values
            .iter_mut()
            .filter_map(Value::as_inline_table_mut)
            .find(|table| is_named(*table))
            .map(|table| table as &mut dyn TableLike),
        Item::None | Item::Value(_) | Item::Table(_) => None,
    }
}

fn set(route: &mut dyn TableLike, key: &str, item: &Item) {
    match (route.get_mut(key), item) {
        (Some(Item::Value(held)), Item::Value(value)) => {
            let around = held.decor().clone();
            *held = value.clone();
            *held.decor_mut() = around;
        }
        _ => {
            route.insert(key, item.clone());
        }
    }
}
