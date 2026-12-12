//! RESTful helpers: scaffold a CRUD folder for a resource.

use crate::model::*;

/// A folder with List/Get/Create/Replace/Update/Delete requests for `resource` under `base_url`.
///
/// `crud_folder("users", "https://api.example.com/")` gives a "Users" folder with
/// `GET {base}/users`, `GET {base}/users/:id`, `POST {base}/users`, `PUT/PATCH/DELETE {base}/users/:id`,
/// each with a test checking the conventional status code. An empty `base_url` uses `{{baseUrl}}`.
pub fn crud_folder(resource: &str, base_url: &str) -> Folder {
    let path = resource.trim().trim_matches('/');
    let path = if path.is_empty() { "items" } else { path };
    let base = base_url.trim().trim_end_matches('/');
    let base = if base.is_empty() { "{{baseUrl}}" } else { base };
    let collection_url = format!("{base}/{path}");
    let item_url = format!("{collection_url}/:id");

    // Human words of the last path segment: "blog-posts" → ["blog", "posts"].
    let last = path.rsplit('/').next().unwrap_or(path);
    let words: Vec<String> =
        last.split(['-', '_', ' ', '.']).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let words = if words.is_empty() { vec![last.to_lowercase()] } else { words };
    let plural = words.join(" ");
    let singular = match words.split_last() {
        Some((tail, head)) => {
            let mut w = head.to_vec();
            w.push(singularize(tail));
            w.join(" ")
        }
        None => plural.clone(),
    };

    let mut folder = Folder::new(words.iter().map(|w| title_case(w)).collect::<Vec<_>>().join(" "));
    folder.description = format!("CRUD requests for `/{path}`.");

    let mut add = |name: String, method: &str, url: &str, body: bool, codes: &[u16]| {
        let mut h = HttpRequest { method: method.into(), url: url.into(), ..Default::default() };
        h.path_vars = crate::url_util::path_vars_from_url(url, &[]);
        if let Some(id) = h.path_vars.iter_mut().find(|v| v.key == "id") {
            id.description = format!("Identifier of the {singular}");
        }
        if body {
            h.headers.push(KeyValue::new("Content-Type", "application/json"));
            h.body = Body::Raw { text: "{\n  \"name\": \"\"\n}".into(), lang: RawLang::Json };
        }
        let mut req = Request::new(name, RequestKind::Http(h));
        req.scripts.test = status_test(codes);
        folder.items.push(Item::Request(req));
    };
    add(format!("List {plural}"), "GET", &collection_url, false, &[200]);
    add(format!("Get {singular}"), "GET", &item_url, false, &[200]);
    add(format!("Create {singular}"), "POST", &collection_url, true, &[201]);
    add(format!("Replace {singular}"), "PUT", &item_url, true, &[200]);
    add(format!("Update {singular}"), "PATCH", &item_url, true, &[200]);
    add(format!("Delete {singular}"), "DELETE", &item_url, false, &[200, 204]);
    folder
}

/// Naive English singular: `categories` → `category`, `addresses` → `address`, `users` → `user`
/// (words ending in `ss`/`us` such as `status` are kept).
fn singularize(word: &str) -> String {
    if let Some(stem) = word.strip_suffix("ies")
        && !stem.is_empty()
    {
        format!("{stem}y")
    } else if word.ends_with("sses") {
        word[..word.len() - 2].to_string()
    } else if let Some(stem) = word.strip_suffix('s')
        && !stem.is_empty()
        && !word.ends_with("ss")
        && !word.ends_with("us")
    {
        stem.to_string()
    } else {
        word.to_string()
    }
}

fn title_case(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `pm.test` script asserting the response code is one of `codes`.
fn status_test(codes: &[u16]) -> String {
    let label = codes.iter().map(u16::to_string).collect::<Vec<_>>().join(" or ");
    let list = codes.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
    format!(
        "pm.test(\"Status code is {label}\", function () {{\n    pm.expect(pm.response.code).to.be.oneOf([{list}]);\n}});\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http(item: &Item) -> (&Request, &HttpRequest) {
        match item {
            Item::Request(r) => match &r.kind {
                RequestKind::Http(h) => (r, h),
                _ => panic!("not HTTP"),
            },
            Item::Folder(_) => panic!("not a request"),
        }
    }

    #[test]
    fn crud_folder_for_users() {
        let f = crud_folder("users", "https://api.example.com/v1/");
        assert_eq!(f.name, "Users");
        let rows: Vec<(String, String, String)> = f
            .items
            .iter()
            .map(|i| {
                let (r, h) = http(i);
                (r.name.clone(), h.method.clone(), h.url.clone())
            })
            .collect();
        let expect = [
            ("List users", "GET", "https://api.example.com/v1/users"),
            ("Get user", "GET", "https://api.example.com/v1/users/:id"),
            ("Create user", "POST", "https://api.example.com/v1/users"),
            ("Replace user", "PUT", "https://api.example.com/v1/users/:id"),
            ("Update user", "PATCH", "https://api.example.com/v1/users/:id"),
            ("Delete user", "DELETE", "https://api.example.com/v1/users/:id"),
        ];
        assert_eq!(rows.len(), expect.len());
        for (row, (n, m, u)) in rows.iter().zip(expect) {
            assert_eq!((row.0.as_str(), row.1.as_str(), row.2.as_str()), (n, m, u));
        }

        let (_, list) = http(&f.items[0]);
        assert!(list.path_vars.is_empty());
        assert_eq!(list.body, Body::None);

        let (get, h) = http(&f.items[1]);
        assert_eq!(h.path_vars.len(), 1);
        assert_eq!(h.path_vars[0].key, "id");
        assert!(get.scripts.test.contains("pm.expect(pm.response.code).to.be.oneOf([200])"));

        let (create, h) = http(&f.items[2]);
        assert!(h.headers.iter().any(|kv| kv.key == "Content-Type" && kv.value == "application/json"));
        let Body::Raw { text, lang: RawLang::Json } = &h.body else { panic!("expected JSON body") };
        assert_eq!(serde_json::from_str::<serde_json::Value>(text).unwrap(), serde_json::json!({"name": ""}));
        assert!(create.scripts.test.contains("oneOf([201])"));

        for i in [3, 4] {
            let (r, h) = http(&f.items[i]);
            assert!(matches!(h.body, Body::Raw { lang: RawLang::Json, .. }));
            assert!(r.scripts.test.contains("oneOf([200])"));
        }

        let (del, h) = http(&f.items[5]);
        assert_eq!(h.body, Body::None);
        assert!(del.scripts.test.contains("oneOf([200, 204])"));
        assert!(del.scripts.test.starts_with("pm.test(\"Status code is 200 or 204\""));
    }

    #[test]
    fn crud_folder_defaults_and_plurals() {
        let f = crud_folder("/categories/", "");
        assert_eq!(f.name, "Categories");
        let (r, h) = http(&f.items[1]);
        assert_eq!(r.name, "Get category");
        assert_eq!(h.url, "{{baseUrl}}/categories/:id");
        assert_eq!(crate::url_util::path_var_names(&h.url), vec!["id"]);

        let f = crud_folder("blog-posts", "http://localhost:3000");
        assert_eq!(f.name, "Blog Posts");
        assert_eq!(http(&f.items[0]).0.name, "List blog posts");
        assert_eq!(http(&f.items[2]).0.name, "Create blog post");
        assert_eq!(http(&f.items[0]).1.url, "http://localhost:3000/blog-posts");

        assert_eq!(singularize("addresses"), "address");
        assert_eq!(singularize("status"), "status");
        assert_eq!(singularize("class"), "class");
        assert_eq!(singularize("data"), "data");
    }
}
