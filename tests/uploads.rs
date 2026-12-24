//! Files from upload to query, their versions and their removal, on this machine and in an object
//! storage.

use invariant_engine::app::App;
use invariant_engine::names::Sees;
use invariant_query::uploads::{UploadRequest, UploadResult};
use serde_json::json;
use std::sync::Arc;

async fn send(app: &Arc<App>, name: &str, text: &str, replace: Option<&str>, accept: bool) -> anyhow::Result<UploadResult> {
    app.upload_csv("sheets", text.as_bytes().to_vec(), UploadRequest { name, replace, sheet: None, accept, who: "test" }).await
}

/// Every file below a folder.
fn files(dir: &std::path::Path) -> Vec<String> {
    let Ok(all) = std::fs::read_dir(dir) else { return vec![] };
    all.flatten().flat_map(|e| if e.path().is_dir() { files(&e.path()) } else { vec![e.path().to_string_lossy().into_owned()] }).collect()
}

async fn original(app: &App, version: Option<u64>) -> (String, String) {
    use futures::TryStreamExt;
    let (parts, name) = app.original_file("sheets", "bestellungen", version).await.unwrap();
    (String::from_utf8(parts.try_concat().await.unwrap()).unwrap(), name)
}

async fn source(app: &Arc<App>, settings: serde_json::Value) {
    let config = serde_json::from_value(json!({"id": "sheets", "kind": "csv", "title": "Sheets", "domain": "sales", "settings": settings, "selected_tables": app.source_configs().first().and_then(|c| c.selected_tables.clone()).unwrap_or_default()})).unwrap();
    assert!(app.upsert_source(config, None).await.unwrap().connected);
}

async fn rows(app: &App, sql: &str) -> String {
    json!(app.engine.sql(sql, &Default::default(), 100, false).await.unwrap().rows).to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_csv_can_be_uploaded_updated_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "sheets", "kind": "csv", "title": "Sheets", "domain": "sales", "selected_tables": []})).unwrap();
    assert!(app.upsert_source(config, None).await.unwrap().connected);

    let r = send(&app, "Bestellungen.csv", "id;plz;betrag\n1;01067;1.234,50\n2;99999;3,5\n", None, false).await.unwrap();
    assert!(r.applied && r.table == "bestellungen" && r.status.unwrap().connected);
    assert_eq!(rows(&app, "SELECT plz, betrag FROM sheets.files.bestellungen ORDER BY id").await, r#"[["01067",1234.5],["99999",3.5]]"#);
    let iri = app.ks.iris.table(&app.source_configs()[0].selected_tables.as_ref().unwrap()[0]).as_str().to_string();
    assert!(app.ks.iter_graph(&app.ks.iris.graph(invariant_core::vocab::Layer::Sources, "sheets")).iter().any(|q| q.subject.to_string().contains(&iri)));

    // The same name again is no silent replacement.
    assert!(send(&app, "bestellungen.csv", "a\n1\n", None, false).await.err().unwrap().to_string().contains("exists already"));
    // More rows and columns go in at once; a lost column or another type only when accepted.
    let r = send(&app, "april.csv", "id;plz;betrag;land\n3;01067;1,5;DE\n", Some("bestellungen"), false).await.unwrap();
    assert!(r.applied && r.changes.unwrap().added == ["land"]);
    let r = send(&app, "mai.csv", "id;betrag\nx;1,5\n", Some("bestellungen"), false).await.unwrap();
    let c = r.changes.unwrap();
    assert!(!r.applied && c.removed == ["plz", "land"] && c.retyped.len() == 1);
    assert_eq!(rows(&app, "SELECT id, land FROM sheets.files.bestellungen").await, r#"[[3,"DE"]]"#);
    assert!(send(&app, "mai.csv", "id;betrag\nx;1,5\n", Some("bestellungen"), true).await.unwrap().applied);
    assert_eq!(rows(&app, "SELECT id FROM sheets.files.bestellungen").await, r#"[["x"]]"#);
    // A broken file changes nothing.
    assert!(send(&app, "x.csv", "id;betrag\n1\n", Some("bestellungen"), true).await.is_err());
    let stored = || files(&dir.path().join("uploads/sheets"));
    // Three versions with their originals, and a log that begins with the empty table.
    assert_eq!(
        (
            stored().iter().filter(|f| f.ends_with(".parquet")).count(),
            stored().iter().filter(|f| f.ends_with(".csv")).count(),
            stored().iter().filter(|f| f.contains("_delta_log")).count(),
            stored().len()
        ),
        (3, 3, 4, 11)
    );
    // The files as they came are kept beside what queries read.
    assert_eq!(original(&app, None).await, ("id;betrag\nx;1,5\n".into(), "mai.csv".into()));
    assert_eq!(original(&app, Some(1)).await.1, "Bestellungen.csv");
    // Every version can be asked, by its number and by its time, with the columns it had.
    assert_eq!(rows(&app, "SELECT plz FROM sheets.files.bestellungen VERSION AS OF 1 ORDER BY id").await, r#"[["01067"],["99999"]]"#);
    assert_eq!(rows(&app, "SELECT b.land, bestellungen.id FROM Bestellungen FOR VERSION AS OF 2 b JOIN bestellungen ON true").await, r#"[["DE","x"]]"#);
    let second = app.uploaded_files("sheets").unwrap()["bestellungen"].at("x", Some(invariant_core::when::When::Version(2))).unwrap().uploaded_at.clone();
    assert_eq!(rows(&app, &format!("SELECT count(*) FROM bestellungen TIMESTAMP AS OF '{second}' WHERE bestellungen.id = 3")).await, "[[1]]");
    assert_eq!(rows(&app, "SELECT count(*) FROM sheets.files.\"bestellungen@v1\"").await, "[[2]]");
    let wrong = async |sql: &str| app.engine.sql(sql, &Default::default(), 1, false).await.unwrap_err().to_string();
    assert!(wrong("SELECT 1 FROM bestellungen VERSION AS OF 9").await.contains("the newest is 3"));
    assert!(wrong("SELECT 1 FROM bestellungen TIMESTAMP AS OF '2020-01-01'").await.contains("the oldest version is of"));

    send(&app, "kunden.csv", "id,name\n1,Ada\n", None, false).await.unwrap();
    assert_eq!(rows(&app, "SELECT count(*) FROM sheets.files.kunden k JOIN sheets.files.bestellungen b ON b.id <> k.name").await, "[[1]]");
    // Everything is there again after a restart.
    drop(app);
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    app.connect_all().await;
    assert_eq!(rows(&app, "SELECT name FROM sheets.files.kunden").await, r#"[["Ada"]]"#);

    app.remove_upload("sheets", "bestellungen", "test").await.unwrap();
    assert!(app.engine.sql("SELECT * FROM sheets.files.bestellungen", &Default::default(), 100, false).await.is_err());
    assert_eq!((stored().iter().filter(|f| f.contains("bestellungen")).count(), app.uploaded_files("sheets").unwrap().len()), (0, 1));
    app.remove_source("sheets").await.unwrap();
    assert!(!dir.path().join("uploads/sheets").exists());
}

/// Somebody decides how long versions stay and how much space all of them have.
#[tokio::test(flavor = "multi_thread")]
async fn versions_go_when_nobody_wants_them_any_more() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    source(&app, json!({"keep_versions": "2"})).await;
    for n in 1..=4 {
        send(&app, "a.csv", &format!("n\n{n}\n"), (n > 1).then_some("a"), false).await.unwrap();
    }
    let parquet = || files(&dir.path().join("uploads")).iter().filter(|f| f.ends_with(".parquet")).count();
    assert_eq!((rows(&app, "SELECT n FROM a VERSION AS OF 3").await.as_str(), parquet()), ("[[3]]", 2));
    let gone = app.engine.sql("SELECT n FROM a VERSION AS OF 2", &Default::default(), 1, false).await.unwrap_err().to_string();
    assert!(gone.contains("no longer kept: the oldest is 3"), "{gone}");
    // By their age: that of the day they were replaced.
    let path = dir.path().join("uploads/sheets/files.json");
    let mut known: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    source(&app, json!({"keep_days": "30"})).await;
    assert_eq!((app.forget_versions().await.unwrap(), parquet()), (0, 2));
    known["a"]["earlier"][0]["replaced_at"] = json!((chrono::Utc::now() - chrono::Duration::days(31)).to_rfc3339());
    std::fs::write(&path, known.to_string()).unwrap();
    assert_eq!((app.forget_versions().await.unwrap(), parquet(), rows(&app, "SELECT n FROM a").await.as_str()), (1, 1, "[[4]]"));
    // The space is that of all files together. What does not fit changes nothing.
    let used = app.uploads_used().unwrap().bytes;
    assert_eq!(used, files(&dir.path().join("uploads")).iter().filter(|f| !f.ends_with(".json")).map(|f| std::fs::metadata(f).unwrap().len()).sum::<u64>());
    let big = dir.path().join("big.csv");
    std::fs::write(&big, format!("n\n{}", "12345\n".repeat(1000))).unwrap();
    let new = |replace| UploadRequest { name: "big.csv", replace, who: "test", ..Default::default() };
    let e = app.upload_within("sheets", &big, new(None), Some(used + 6002)).await.err().unwrap().to_string();
    assert!(e.contains("INVARIANT_STORAGE_MB") && app.uploads_used().unwrap().bytes == used, "{e}");
    assert!(app.upload_within("sheets", &big, new(None), Some(used + 100_000)).await.unwrap().applied);
    let wrong = serde_json::from_value(json!({"id": "x", "kind": "csv", "title": "x", "domain": "x", "settings": {"keep_days": "long"}})).unwrap();
    assert!(app.upsert_source(wrong, None).await.unwrap_err().to_string().contains("whole number"));
}

/// Without a setting nothing goes, and what an approved number was calculated from stays even
/// when somebody sets a limit.
#[tokio::test(flavor = "multi_thread")]
async fn the_data_behind_an_approved_number_stays() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    source(&app, json!({})).await;
    send(&app, "a.csv", "n\n1\n", None, false).await.unwrap();
    send(&app, "a.csv", "n\n2\n", Some("a"), false).await.unwrap();
    let saved = app.save_result("Total", "", "SELECT SUM(n) FROM sheets.files.a", &Default::default(), json!({}), "human:ana", Sees::All).await.unwrap();
    assert_eq!(saved.asked[0].data_version.as_deref(), Some("delta:2"));
    app.approve_result(&saved.id, "human:ben", Sees::All).unwrap();
    for n in 3..=5 {
        send(&app, "a.csv", &format!("n\n{n}\n"), Some("a"), false).await.unwrap();
    }
    let kept = |app: &App| {
        let file = app.uploaded_files("sheets").unwrap()["a"].clone();
        std::iter::once(file.version()).chain(file.earlier.iter().map(|f| f.version())).collect::<Vec<_>>()
    };
    assert_eq!(kept(&app), [5, 4, 3, 2, 1]);
    source(&app, json!({"keep_versions": "1"})).await;
    app.forget_versions().await.unwrap();
    assert_eq!(kept(&app), [5, 2]);
    // The number can be calculated again from the data it came from.
    assert_eq!(rows(&app, "SELECT SUM(n) FROM sheets.files.a VERSION AS OF 2").await, "[[2]]");
    assert_eq!(app.result(&saved.id, Sees::All).unwrap().rows, saved.rows);
}

/// Workbooks and Parquet files become the same tables as CSV.
#[tokio::test(flavor = "multi_thread")]
async fn excel_and_parquet_are_taken_too() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    source(&app, json!({})).await;
    let book = |sheets: &[(&str, &str)]| {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(vec![]));
        let mut put = |name: String, body: String| {
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        };
        let each = |f: &dyn Fn(usize, &str) -> String| sheets.iter().enumerate().map(|(i, s)| f(i, s.0)).collect::<String>();
        put("xl/workbook.xml".into(), format!("<workbook xmlns:r=\"r\"><sheets>{}</sheets></workbook>", each(&|i, n| format!("<sheet name=\"{n}\" r:id=\"r{i}\"/>"))));
        put("xl/_rels/workbook.xml.rels".into(), format!("<Relationships>{}</Relationships>", each(&|i, _| format!("<Relationship Id=\"r{i}\" Target=\"/xl/worksheets/s{i}.xml\"/>"))));
        put("xl/styles.xml".into(), "<styleSheet><cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/></cellXfs></styleSheet>".into());
        for (i, s) in sheets.iter().enumerate() {
            put(format!("xl/worksheets/s{i}.xml"), format!("<worksheet><sheetData>{}</sheetData></worksheet>", s.1))
        }
        z.finish().unwrap().into_inner()
    };
    let sheet = "<row r=\"1\"><c t=\"str\"><v>Order no</v></c><c t=\"str\"><v>paid on</v></c></row><row r=\"2\"><c><v>7</v></c><c s=\"1\"><v>46082</v></c></row>";
    let go = async |name: &str, bytes: Vec<u8>, sheet: Option<&str>, replace: Option<&str>| app.upload_csv("sheets", bytes, UploadRequest { name, sheet, replace, accept: false, who: "test" }).await;
    let r = go("Q1.xlsx", book(&[("Umsatz", sheet), ("Leer", "")]), None, None).await.unwrap();
    assert_eq!((r.applied, r.table.as_str(), r.file.unwrap().sheet.as_deref()), (true, "q1", Some("Umsatz")));
    assert_eq!(rows(&app, "SELECT \"Order no\", CAST(\"paid on\" AS VARCHAR) FROM q1").await, r#"[[7,"2026-03-01"]]"#);
    // With several sheets somebody has to say which. Each can become a table.
    let two = || book(&[("Notes", "<row><c t=\"str\"><v>a</v></c></row>"), ("Umsatz", sheet)]);
    let r = go("Q2.xlsx", two(), None, None).await.unwrap();
    assert!(!r.applied && r.sheets == ["Notes", "Umsatz"] && app.uploaded_files("sheets").unwrap().len() == 1);
    assert_eq!(go("Q2.xlsx", two(), Some("Umsatz"), None).await.unwrap().table, "q2_umsatz");
    assert!(go("Q2.xlsx", two(), Some("Costs"), None).await.is_err());
    // A new version comes from the sheet of the same name.
    assert!(go("Q2.xlsx", two(), None, Some("q1")).await.unwrap().applied);

    let parquet = files(&dir.path().join("uploads")).into_iter().find(|f| f.ends_with(".parquet") && f.contains("/q1/")).unwrap();
    let r = go("orders.parquet", std::fs::read(&parquet).unwrap(), None, None).await.unwrap();
    assert!(r.applied && r.file.unwrap().original.unwrap().ends_with(".parquet"));
    assert_eq!(rows(&app, "SELECT o.\"Order no\" FROM orders o JOIN q1 USING (\"paid on\")").await, "[[7]]");
    assert!(go("x.parquet", b"PAR1 broken".to_vec(), None, None).await.is_err() && go("x.csv", vec![0xD0, 0xCF, 0x11, 0xE0], None, None).await.err().unwrap().to_string().contains(".xls"));
}

type Bucket = Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>;

/// As much of S3 as uploads need. It only answers to requests that are signed.
async fn bucket() -> (String, Bucket) {
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Method, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    let all = Bucket::default();
    let held = all.clone();
    let app = axum::Router::new().fallback(move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let held = held.clone();
        async move {
            let head = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            if !head("authorization").contains("Credential=key/") {
                return StatusCode::FORBIDDEN.into_response();
            }
            let name = uri.path().trim_start_matches("/files").trim_start_matches('/').to_string();
            let query = uri.query().unwrap_or_default().to_string();
            let mut all = held.lock().unwrap();
            let when = "Thu, 24 Dec 2026 10:00:00 GMT";
            match method {
                Method::PUT if !head("if-none-match").is_empty() && all.contains_key(&name) => StatusCode::PRECONDITION_FAILED.into_response(),
                Method::PUT => {
                    all.insert(name, body.to_vec());
                    [("etag", "\"e\"")].into_response()
                }
                Method::GET if query.contains("list-type=2") => {
                    let prefix = query.split('&').find_map(|p| p.strip_prefix("prefix=")).unwrap_or_default().replace("%2F", "/");
                    let after = query.split('&').find_map(|p| p.strip_prefix("start-after=")).unwrap_or_default().replace("%2F", "/");
                    let found: String = all
                        .iter()
                        .filter(|(k, _)| k.starts_with(&prefix) && **k > after)
                        .map(|(k, v)| format!("<Contents><Key>{k}</Key><LastModified>2026-12-24T10:00:00.000Z</LastModified><ETag>e</ETag><Size>{}</Size></Contents>", v.len()))
                        .collect();
                    format!("<ListBucketResult><IsTruncated>false</IsTruncated>{found}</ListBucketResult>").into_response()
                }
                Method::GET | Method::HEAD => {
                    let Some(v) = all.get(&name) else { return StatusCode::NOT_FOUND.into_response() };
                    let range = head("range");
                    let (from, to) = range.strip_prefix("bytes=").and_then(|r| r.split_once('-')).map_or((0, v.len()), |(a, b)| {
                        if a.is_empty() { (v.len() - b.parse::<usize>().unwrap().min(v.len()), v.len()) } else { (a.parse().unwrap(), b.parse::<usize>().map_or(v.len(), |b| (b + 1).min(v.len()))) }
                    });
                    let status = if range.is_empty() { StatusCode::OK } else { StatusCode::PARTIAL_CONTENT };
                    let about = [
                        ("etag", "\"e\"".to_string()),
                        ("last-modified", when.to_string()),
                        ("content-range", format!("bytes {from}-{}/{}", to.max(1) - 1, v.len())),
                        ("content-length", (to - from).to_string()),
                    ];
                    let body = if method == Method::HEAD { vec![] } else { v[from..to].to_vec() };
                    let mut r: Response = (status, about, body).into_response();
                    if range.is_empty() {
                        r.headers_mut().remove("content-range");
                    }
                    r
                }
                Method::POST if query.starts_with("delete") => {
                    let text = String::from_utf8_lossy(&body).to_string();
                    let gone: String = text
                        .split("<Key>")
                        .skip(1)
                        .filter_map(|k| k.split("</Key>").next())
                        .map(|k| {
                            all.remove(k);
                            format!("<Deleted><Key>{k}</Key></Deleted>")
                        })
                        .collect();
                    format!("<DeleteResult>{gone}</DeleteResult>").into_response()
                }
                Method::DELETE => {
                    all.remove(&name);
                    StatusCode::NO_CONTENT.into_response()
                }
                _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (at, all)
}

#[tokio::test(flavor = "multi_thread")]
async fn files_can_be_kept_in_an_object_storage() {
    use invariant_query::storage::Storage;
    let (at, held) = bucket().await;
    let storage = || {
        Storage::remote(
            "s3://files/invariant",
            [("AWS_ENDPOINT", at.as_str()), ("AWS_ALLOW_HTTP", "true"), ("AWS_REGION", "eu-central-1"), ("AWS_ACCESS_KEY_ID", "key"), ("AWS_SECRET_ACCESS_KEY", "secret"), ("REGION", "nowhere")]
                .map(|(k, v)| (k.to_string(), v.to_string())),
        )
        .unwrap()
    };
    let names = || held.lock().unwrap().keys().cloned().collect::<Vec<_>>();
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(Some(dir.path()), "https://example.test/").unwrap();
    source(&app, json!({})).await;
    // One was here before there was a bucket, and moves.
    send(&app, "bestellungen.csv", "id;plz\n1;01067\n", None, false).await.unwrap();
    app.store_uploads_in(storage());
    app.connect_all().await;
    assert_eq!(names().len(), 4, "{:?}", names());
    assert!(names().iter().any(|n| n == "invariant/sheets/bestellungen/_delta_log/00000000000000000001.json"));
    assert_eq!(files(&dir.path().join("uploads")).iter().filter(|f| !f.ends_with("files.json")).count(), 0);
    send(&app, "bestellungen.csv", "id;plz\n2;02000\n", Some("bestellungen"), false).await.unwrap().applied.then_some(()).unwrap();
    send(&app, "kunden.csv", "id,name\n2,Ada\n", None, false).await.unwrap();
    assert_eq!(rows(&app, "SELECT k.name, b.plz FROM kunden k JOIN bestellungen b USING (id)").await, r#"[["Ada","02000"]]"#);
    assert_eq!(rows(&app, "SELECT plz FROM bestellungen VERSION AS OF 1").await, r#"[["01067"]]"#);
    assert_eq!(original(&app, Some(1)).await.0, "id;plz\n1;01067\n");
    assert_eq!(files(&dir.path().join("uploads")).iter().filter(|f| !f.ends_with("files.json")).count(), 0, "nothing stays here");
    // An archive has the files in it, so that it can be restored without the bucket.
    let (file, _) = app.archive().await.unwrap();
    let kept: Vec<String> = zip::ZipArchive::new(file).unwrap().file_names().map(|n| n.unwrap().into_owned()).filter(|n| n.starts_with("uploads/")).collect();
    assert_eq!(kept.len(), names().len() + 1, "{kept:?}");
    app.remove_upload("sheets", "bestellungen", "test").await.unwrap();
    assert!(names().iter().all(|n| n.contains("kunden")) && names().len() == 4);
    app.remove_source("sheets").await.unwrap();
    assert!(names().is_empty());
}
