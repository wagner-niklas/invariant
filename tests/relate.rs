//! Finding out how tables belong together, against databases whose relationships are known.
//!
//! The databases have the tables and column names of well-known examples (Chinook, Northwind,
//! Sakila, TPC-H and the MySQL employees database), filled with made-up rows. No key is declared
//! anywhere, so names and values are all there is. `bun run test relate` prints the result.

use invariant_core::vocab::ColumnRef;
use invariant_engine::app::App;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// `Table rows: column kind, …`. Kinds: `key` (1, 2, 3), `key+N` (from N), `code:X` (X with a
/// number), `>Table.Column` (a value found there), `?>…` (with gaps), `word`, `text`, `money`,
/// `1-9`, `date`, `null`.
const CHINOOK: &str = "
Artist 275: ArtistId key, Name text
Album 347: AlbumId key, Title text, ArtistId >Artist.ArtistId
Employee 8: EmployeeId key, LastName text, FirstName text, Title word, ReportsTo ?>Employee.EmployeeId, HireDate date, City word
Customer 59: CustomerId key, FirstName text, Company text, Country word, SupportRepId >Employee.EmployeeId
Genre 25: GenreId key, Name text
MediaType 5: MediaTypeId key, Name text
Track 3503: TrackId key, Name text, AlbumId >Album.AlbumId, MediaTypeId >MediaType.MediaTypeId, GenreId >Genre.GenreId, Composer text, Milliseconds 1000-900000, Bytes 100000-9000000, UnitPrice money
Invoice 412: InvoiceId key, CustomerId >Customer.CustomerId, InvoiceDate date, BillingCountry word, Total money
InvoiceLine 2240: InvoiceLineId key, InvoiceId >Invoice.InvoiceId, TrackId >Track.TrackId, UnitPrice money, Quantity 1-3
Playlist 18: PlaylistId key, Name text
PlaylistTrack 8715: PlaylistId >Playlist.PlaylistId, TrackId >Track.TrackId";
const NORTHWIND: &str = "
Categories 8: CategoryID key, CategoryName text, Description text
Customers 91: CustomerID code:ALF, CompanyName text, ContactTitle word, City word, Country word
Employees 9: EmployeeID key, LastName text, Title word, HireDate date, City word, ReportsTo ?>Employees.EmployeeID
Suppliers 29: SupplierID key, CompanyName text, City word, Country word
Shippers 3: ShipperID key, CompanyName text
Products 77: ProductID key, ProductName text, SupplierID >Suppliers.SupplierID, CategoryID >Categories.CategoryID, UnitPrice money, UnitsInStock 0-125, UnitsOnOrder 0-100, ReorderLevel 0-30, Discontinued 0-1
Orders 830: OrderID key+10248, CustomerID >Customers.CustomerID, EmployeeID >Employees.EmployeeID, OrderDate date, ShipVia >Shippers.ShipperID, Freight money, ShipCity word
OrderDetails 2155: OrderID >Orders.OrderID, ProductID >Products.ProductID, UnitPrice money, Quantity 1-130, Discount 0-1
Region 4: RegionID key, RegionDescription text
Territories 53: TerritoryID code:0, TerritoryDescription text, RegionID >Region.RegionID
EmployeeTerritories 49: EmployeeID >Employees.EmployeeID, TerritoryID >Territories.TerritoryID";
const SAKILA: &str = "
actor 200: actor_id key, first_name text, last_name text, last_update date
language 6: language_id key, name text, last_update date
category 16: category_id key, name text, last_update date
country 109: country_id key, country text, last_update date
city 600: city_id key, city text, country_id >country.country_id, last_update date
address 603: address_id key, address text, district word, city_id >city.city_id, last_update date
film 1000: film_id key, title text, release_year 2006-2006, language_id >language.language_id, original_language_id null, rental_duration 3-7, rental_rate money, length 46-185, replacement_cost money, rating word
film_actor 5462: actor_id >actor.actor_id, film_id >film.film_id, last_update date
film_category 1000: film_id >film.film_id, category_id >category.category_id, last_update date
store 2: store_id key, manager_staff_id >staff.staff_id, address_id >address.address_id, last_update date
staff 2: staff_id key, first_name text, address_id >address.address_id, store_id >store.store_id, active 0-1
customer 599: customer_id key, store_id >store.store_id, first_name text, address_id >address.address_id, active 0-1, create_date date
inventory 4581: inventory_id key, film_id >film.film_id, store_id >store.store_id, last_update date
rental 9000: rental_id key, rental_date date, inventory_id >inventory.inventory_id, customer_id >customer.customer_id, staff_id >staff.staff_id
payment 9000: payment_id key, customer_id >customer.customer_id, staff_id >staff.staff_id, rental_id >rental.rental_id, amount money";
const TPCH: &str = "
region 5: r_regionkey key+0, r_name text, r_comment text
nation 25: n_nationkey key+0, n_name text, n_regionkey >region.r_regionkey, n_comment text
supplier 100: s_suppkey key, s_name text, s_nationkey >nation.n_nationkey, s_acctbal money
customer 1500: c_custkey key, c_name text, c_nationkey >nation.n_nationkey, c_acctbal money, c_mktsegment word
part 2000: p_partkey key, p_name text, p_brand word, p_size 1-50, p_container word, p_retailprice money
partsupp 8000: ps_partkey >part.p_partkey, ps_suppkey >supplier.s_suppkey, ps_availqty 1-9999, ps_supplycost money
orders 15000: o_orderkey key, o_custkey >customer.c_custkey, o_orderstatus word, o_totalprice money, o_orderdate date, o_shippriority 0-0
lineitem 30000: l_orderkey >orders.o_orderkey, l_partkey >part.p_partkey, l_suppkey >supplier.s_suppkey, l_linenumber 1-7, l_quantity 1-50, l_shipdate date, l_shipmode word";
const EMPLOYEES: &str = "
employees 5000: emp_no key+10001, birth_date date, first_name text, gender word, hire_date date
departments 9: dept_no code:d00, dept_name text
dept_emp 5500: emp_no >employees.emp_no, dept_no >departments.dept_no, from_date date, to_date date
dept_manager 24: emp_no >employees.emp_no, dept_no >departments.dept_no, from_date date
titles 7000: emp_no >employees.emp_no, title word, from_date date
salaries 20000: emp_no >employees.emp_no, salary 38000-158000, from_date date";
/// The next three were written after the rules were done, to see how they do on names they were
/// not made for: Stack Exchange, AdventureWorks and the shop part of TPC-DS. On the first run
/// 40 of 45 were found and 5 of the 45 answers were wrong. Two rules were added after that.
const STACK: &str = "
Users 4000: Id key, Reputation 1-90000, DisplayName text, Location word, UpVotes 0-500, DownVotes 0-90
Posts 12000: Id key, PostTypeId 1-2, ParentId ?>Posts.Id, AcceptedAnswerId ?>Posts.Id, Score 0-300, ViewCount 0-9000, OwnerUserId ?>Users.Id, LastEditorUserId ?>Users.Id, Title text, AnswerCount 0-20, CommentCount 0-30
Comments 15000: Id key, PostId >Posts.Id, Score 0-50, UserId ?>Users.Id, CreationDate date
Votes 20000: Id key, PostId >Posts.Id, VoteTypeId 1-15, CreationDate date
Badges 7000: Id key, UserId >Users.Id, Name word, Class 1-3
Tags 600: Id key, TagName text, Count 1-9000, WikiPostId ?>Posts.Id
PostLinks 900: Id key, PostId >Posts.Id, RelatedPostId >Posts.Id, LinkTypeId 1-3";
const ADVENTURE: &str = "
Person 2000: BusinessEntityID key, PersonType word, Title word
ProductCategory 4: ProductCategoryID key, Name text
ProductSubcategory 37: ProductSubcategoryID key, ProductCategoryID >ProductCategory.ProductCategoryID, Name text
ProductModel 128: ProductModelID key, Name text
UnitMeasure 38: UnitMeasureCode code:U, Name text
Product 504: ProductID key, ProductNumber code:PR-, SafetyStockLevel 4-1000, ReorderPoint 3-750, ListPrice money, SizeUnitMeasureCode ?>UnitMeasure.UnitMeasureCode, WeightUnitMeasureCode ?>UnitMeasure.UnitMeasureCode, DaysToManufacture 0-4, ProductSubcategoryID ?>ProductSubcategory.ProductSubcategoryID, ProductModelID ?>ProductModel.ProductModelID
SalesTerritory 10: TerritoryID key, Name text, SalesYTD money
SalesPerson 17: BusinessEntityID >Person.BusinessEntityID, TerritoryID ?>SalesTerritory.TerritoryID, Bonus money
Customer 1900: CustomerID key, PersonID ?>Person.BusinessEntityID, TerritoryID >SalesTerritory.TerritoryID, AccountNumber code:AW
ShipMethod 5: ShipMethodID key, Name text
SpecialOffer 16: SpecialOfferID key, Description text, MinQty 0-61
SalesOrderHeader 9000: SalesOrderID key+43659, RevisionNumber 8-9, OrderDate date, CustomerID >Customer.CustomerID, TerritoryID >SalesTerritory.TerritoryID, ShipMethodID >ShipMethod.ShipMethodID, SubTotal money
SalesOrderDetail 20000: SalesOrderID >SalesOrderHeader.SalesOrderID, SalesOrderDetailID key, OrderQty 1-44, ProductID >Product.ProductID, SpecialOfferID >SpecialOffer.SpecialOfferID, UnitPrice money
Vendor 104: BusinessEntityID key+1492, Name text, CreditRating 1-5
PurchaseOrderHeader 4000: PurchaseOrderID key, Status 1-4, VendorID >Vendor.BusinessEntityID, ShipMethodID >ShipMethod.ShipMethodID
PurchaseOrderDetail 8800: PurchaseOrderID >PurchaseOrderHeader.PurchaseOrderID, PurchaseOrderDetailID key, OrderQty 3-8000, ProductID >Product.ProductID, ReceivedQty 0-8000";
const TPCDS: &str = "
date_dim 5000: d_date_sk key+2415022, d_date_id code:DT, d_year 1998-2003, d_moy 1-12, d_dom 1-31
item 1800: i_item_sk key, i_item_id code:IT, i_brand_id 1001001-1001009, i_class_id 1-16, i_manufact_id 1-1000, i_color word
customer 3000: c_customer_sk key, c_customer_id code:CU, c_current_cdemo_sk ?>customer_demographics.cd_demo_sk, c_current_hdemo_sk ?>household_demographics.hd_demo_sk, c_current_addr_sk >customer_address.ca_address_sk, c_first_sales_date_sk ?>date_dim.d_date_sk, c_birth_year 1930-1992
customer_address 1500: ca_address_sk key, ca_address_id code:AD, ca_state word
customer_demographics 6000: cd_demo_sk key, cd_gender word, cd_dep_count 0-6
household_demographics 720: hd_demo_sk key, hd_income_band_sk >income_band.ib_income_band_sk, hd_dep_count 0-9, hd_vehicle_count 0-4
income_band 20: ib_income_band_sk key, ib_lower_bound 0-190001
store 12: s_store_sk key, s_store_id code:ST, s_number_employees 200-300, s_market_id 1-10
promotion 300: p_promo_sk key, p_promo_id code:PM, p_start_date_sk >date_dim.d_date_sk, p_end_date_sk >date_dim.d_date_sk, p_item_sk >item.i_item_sk
store_sales 25000: ss_sold_date_sk ?>date_dim.d_date_sk, ss_item_sk >item.i_item_sk, ss_customer_sk ?>customer.c_customer_sk, ss_cdemo_sk ?>customer_demographics.cd_demo_sk, ss_hdemo_sk ?>household_demographics.hd_demo_sk, ss_addr_sk ?>customer_address.ca_address_sk, ss_store_sk ?>store.s_store_sk, ss_promo_sk ?>promotion.p_promo_sk, ss_ticket_number 1-2400, ss_quantity 1-100, ss_sales_price money";
/// Two systems: the shop knows its customers by number, the CRM keeps that number of some.
const SHOP: &str = "
customers 3000: id key, customer_number code:K-7, name text, country word
products 200: id key, sku code:SKU, name text
orders 9000: id key, customer_id >customers.id, product_id >products.id, quantity 1-9";
const CRM: &str = "
accounts 2500: id key, shop_customer_no ?>shop.customers.customer_number, title text, employees 1-5000
contacts 4000: id key, account_id >accounts.id, language word
opportunities 1500: id key, account_id >accounts.id, stage word, probability 0-100";

/// Tables larger than the sample: their keys are read once more, and only those.
const LARGE: &str = "
accounts 90000: id key, number code:AC-, name text
orders 70000: id key, account_id >accounts.id, amount money
vip 40: id key, account_id >accounts.id, note text
ledger 60000: id key, booked_for >accounts.number, kind word";

/// The same numbers on every run.
struct Dice(u64);
impl Dice {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % below.max(1)
    }
}

type Values = BTreeMap<String, Vec<String>>;

/// Makes the database and says which column points at which.
fn fill(path: &Path, id: &str, schema: &str, keys: &mut Values) -> BTreeSet<(String, String)> {
    let mut dice = Dice(42);
    let mut truth = BTreeSet::new();
    let lines: Vec<(&str, usize, Vec<(&str, &str)>)> = schema
        .trim()
        .lines()
        .map(|l| {
            let (head, columns) = l.split_once(": ").unwrap();
            let (table, rows) = head.split_once(' ').unwrap();
            (table, rows.parse().unwrap(), columns.split(", ").map(|c| c.split_once(' ').unwrap()).collect())
        })
        .collect();
    // Keys first: tables point at each other in circles.
    for (table, rows, columns) in &lines {
        for (c, kind) in columns {
            let of: Vec<String> = if let Some(from) = kind.strip_prefix("key") {
                let from: usize = from.trim_start_matches('+').parse().unwrap_or(1);
                (from..from + rows).map(|n| n.to_string()).collect()
            } else if let Some(p) = kind.strip_prefix("code:") {
                (1..=*rows).map(|n| format!("{p}{:05}", n * 7919 % 99_991)).collect()
            } else {
                continue;
            };
            keys.insert(format!("{id}.{table}.{c}"), of);
        }
    }
    let mut db = rusqlite::Connection::open(path).unwrap();
    let tx = db.transaction().unwrap();
    for (table, rows, columns) in &lines {
        // As a real schema would: `00123` is text.
        let number = |k: &str| k.starts_with("key") || k.split_once('-').is_some_and(|(a, _)| a.parse::<u64>().is_ok());
        let declared: Vec<String> = columns
            .iter()
            .map(|(c, k)| {
                let target = k.trim_start_matches('?').strip_prefix('>').map(|t| if t.matches('.').count() == 1 { format!("{id}.{t}") } else { t.to_string() });
                let kind = if number(k) || *k == "null" || target.as_ref().is_some_and(|t| keys[t].iter().all(|v| v.parse::<u64>().is_ok_and(|n| n.to_string() == *v))) {
                    "INTEGER"
                } else if *k == "money" {
                    "REAL"
                } else if *k == "date" {
                    "DATE"
                } else {
                    "TEXT"
                };
                if let Some(t) = target {
                    truth.insert((format!("{id}.{table}.{c}"), t));
                }
                format!("\"{c}\" {kind}")
            })
            .collect();
        tx.execute_batch(&format!("CREATE TABLE \"{table}\" ({})", declared.join(", "))).unwrap();
        let mut insert = tx.prepare(&format!("INSERT INTO \"{table}\" VALUES ({})", vec!["?"; columns.len()].join(", "))).unwrap();
        for row in 0..*rows {
            let values: Vec<Option<String>> = columns
                .iter()
                .map(|(c, k)| {
                    if let Some(own) = keys.get(&format!("{id}.{table}.{c}")) {
                        return Some(own[row].clone());
                    }
                    if let Some(t) = k.trim_start_matches('?').strip_prefix('>') {
                        if k.starts_with('?') && dice.next(5) == 0 {
                            return None;
                        }
                        let from = &keys[&if t.matches('.').count() == 1 { format!("{id}.{t}") } else { t.to_string() }];
                        return Some(from[dice.next(from.len() as u64) as usize].clone());
                    }
                    if let Some((a, b)) = k.split_once('-').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))) {
                        return Some((a + dice.next(b - a + 1)).to_string());
                    }
                    Some(match *k {
                        "word" => ["red", "green", "blue", "north", "south"][dice.next(5) as usize].to_string(),
                        "text" => format!("{table} {c} {row}"),
                        "money" => format!("{}.{:02}", dice.next(500), dice.next(100)),
                        "date" => format!("20{:02}-{:02}-{:02}", 10 + dice.next(15), 1 + dice.next(12), 1 + dice.next(28)),
                        "null" => return None,
                        other => panic!("{other}"),
                    })
                })
                .collect();
            insert.execute(rusqlite::params_from_iter(values)).unwrap();
        }
    }
    tx.commit().unwrap();
    // A column without values cannot be found, by anybody.
    truth
}

async fn open(dir: &Path, schemas: &[(&str, &str)]) -> (Arc<App>, BTreeSet<(String, String)>) {
    let app = App::open(None, "https://example.test/").unwrap();
    let (mut truth, mut keys) = (BTreeSet::new(), Values::new());
    for (id, schema) in schemas {
        let path = dir.join(format!("{id}.db"));
        truth.extend(fill(&path, id, schema, &mut keys));
        let config = serde_json::from_value(json!({"id": id, "kind": "sqlite", "title": id, "domain": id, "settings": {"path": path}})).unwrap();
        let st = app.upsert_source(config, None).await.unwrap();
        assert!(st.connected && st.graph_error.is_none(), "{:?} {:?}", st.error, st.graph_error);
    }
    (app, truth)
}

fn short(c: &ColumnRef) -> String {
    format!("{}.{}.{}", c.table.source, c.table.table, c.column)
}

/// The share of what was found that is right, and the share of what is there that was found.
async fn measure(what: &str, databases: &[&[(&str, &str)]]) -> (f64, f64) {
    let tmp = tempfile::tempdir().unwrap();
    let (mut right, mut wrong, mut missed) = (0, vec![], vec![]);
    for schemas in databases {
        let (app, truth) = open(tmp.path(), schemas).await;
        let ids: Vec<String> = schemas.iter().map(|s| s.0.to_string()).collect();
        let (found, report) = app.look_for_relations(&ids, false).await.unwrap();
        assert_eq!(report.skipped, 0, "{:?}", report.why);
        let found: BTreeSet<(String, String)> = found.iter().map(|f| (short(&f.from), short(&f.to))).collect();
        println!("{ids:?}: {} of {} found, {} wrong, {} columns in {} ms", found.intersection(&truth).count(), truth.len(), found.difference(&truth).count(), report.columns, report.millis);
        right += found.intersection(&truth).count();
        wrong.extend(found.difference(&truth).cloned());
        missed.extend(truth.difference(&found).cloned());
    }
    let show = |l: &[(String, String)]| l.iter().map(|(a, b)| format!("\n  {a} -> {b}")).collect::<String>();
    let (precision, recall) = (right as f64 / (right + wrong.len()) as f64, right as f64 / (right + missed.len()) as f64);
    println!("{what}: {right} right, precision {precision:.3}, recall {recall:.3}\nwrong: {}\nmissed: {}", show(&wrong), show(&missed));
    (precision, recall)
}

#[tokio::test(flavor = "multi_thread")]
async fn known_databases() {
    let (precision, recall) =
        measure("known", &[&[("chinook", CHINOOK)], &[("northwind", NORTHWIND)], &[("sakila", SAKILA)], &[("tpch", TPCH)], &[("employees", EMPLOYEES)], &[("shop", SHOP), ("crm", CRM)]]).await;
    assert!(precision >= 0.98 && recall >= 0.95);
}

#[tokio::test(flavor = "multi_thread")]
async fn unseen_databases() {
    let (precision, recall) = measure("unseen", &[&[("stack", STACK)], &[("adventure", ADVENTURE)], &[("tpcds", TPCDS)]]).await;
    assert!(precision >= 0.95 && recall >= 0.85);
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_of_large_tables() {
    let (precision, recall) = measure("large", &[&[("large", LARGE)]]).await;
    assert_eq!((precision, recall), (1.0, 1.0));
}

/// A table is read once, and once a day only.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_read_is_remembered() {
    let tmp = tempfile::tempdir().unwrap();
    let (app, _) = open(tmp.path(), &[("large", LARGE), ("crm", CRM.replace("shop.customers.customer_number", "large.accounts.number").as_str())]).await;
    let all = ["large".to_string(), "crm".to_string()];
    let look = async |fresh| {
        let (found, r) = app.look_for_relations(&all, fresh).await.unwrap();
        (found.iter().map(|f| (short(&f.from), short(&f.to))).collect::<BTreeSet<_>>(), r)
    };
    let (first, r) = look(false).await;
    assert_eq!((first.len(), r.tables, r.reused, r.skipped, r.left), (6, 7, 0, 0, 0), "{first:?}");
    let (second, r) = look(false).await;
    assert_eq!((second == first, r.reused), (true, 7));
    // Only the source that was connected anew is read again.
    app.connect("crm").await.unwrap();
    let (third, r) = look(false).await;
    assert_eq!((third == first, r.reused), (true, 4));
    assert_eq!(look(true).await.1.reused, 0);
    assert!(app.relation_plan().is_none());
}

/// A warehouse is paid for as long as it works: one query for each table, that it stops itself,
/// and none when nothing changed.
#[tokio::test(flavor = "multi_thread")]
async fn a_warehouse_is_asked_little() {
    use invariant_query::sources::SourceSecrets;
    use std::sync::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let log: Arc<Mutex<Vec<serde_json::Value>>> = Default::default();
    let seen = log.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut got = String::new();
                let body = loop {
                    let mut buf = [0; 16384];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    got.push_str(&String::from_utf8_lossy(&buf[..n]));
                    let Some((head, body)) = got.split_once("\r\n\r\n") else { continue };
                    let length = head.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                    if body.len() >= length {
                        break body.to_string();
                    }
                };
                let column = |name: &str, kind: &str, at: usize| json!({"name": name, "type_text": kind, "type_name": kind.to_uppercase(), "position": at});
                let reply = if got.contains("/unity-catalog/catalogs") {
                    json!({"catalogs": [{"name": "main"}]})
                } else if got.contains("/unity-catalog/schemas") {
                    json!({"schemas": [{"name": "s"}]})
                } else if got.contains("/unity-catalog/tables") {
                    json!({"tables": (0..20).map(|i| json!({"name": format!("t{i}"), "table_type": "MANAGED", "table_id": i.to_string(), "columns": [column("id", "bigint", 0), column("code", "string", 1), column("price", "double", 2)]})).collect::<Vec<_>>()})
                } else if got.contains("/sql/statements") {
                    let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
                    let marks = sent["statement"].as_str().unwrap().contains("MD5");
                    seen.lock().unwrap().push(sent);
                    let rows = if marks { json!([["0", "", "2"], ["1", "00000000000000aa", "1"], ["1", "00000000000000ab", "1"], ["2", "00000000000000ac", "2"]]) } else { json!([["1"]]) };
                    json!({"statement_id": "1", "status": {"state": "SUCCEEDED"}, "manifest": {"schema": {"columns": []}}, "result": {"data_array": rows}})
                } else { json!({}) }.to_string();
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await;
            });
        }
    });
    let app = App::open(None, "https://example.test/").unwrap();
    let config = serde_json::from_value(json!({"id": "dbx", "kind": "databricks", "title": "dbx", "domain": "dbx", "settings": {"host": host, "warehouse_id": "w", "catalog": "c"}})).unwrap();
    let st = app.upsert_source(config, Some(SourceSecrets { values: [("token".to_string(), "test".to_string())].into() })).await.unwrap();
    assert!(st.connected, "{:?}", st.error);
    let marks = || std::mem::take(&mut *log.lock().unwrap()).into_iter().filter(|s| s["statement"].as_str().unwrap().contains("MD5")).collect::<Vec<_>>();
    // Connecting it reads nothing.
    assert_eq!((marks().len(), app.relation_plan().unwrap().tables), (0, 20));
    let r = app.find_relations().await.unwrap();
    assert_eq!((r.tables, r.columns, r.skipped, r.left), (20, 40, 0, 0), "{:?}", r.why);
    let sent = marks();
    assert_eq!(sent.len(), 20);
    assert!(sent.iter().all(|s| s["on_wait_timeout"] == "CANCEL" && s["statement"].as_str().unwrap().contains(" LIMIT 20000)")));
    // A person searches again, also after a new connection.
    app.connect("dbx").await.unwrap();
    assert_eq!((app.relation_plan().unwrap().tables, app.find_relations().await.unwrap().reused, marks().len()), (0, 20, 0));
}

/// From the search to a query over both systems and back.
#[tokio::test(flavor = "multi_thread")]
async fn found_approved_used_and_taken_back() {
    use invariant_semantic::review::{ProposalKind, Status};
    let tmp = tempfile::tempdir().unwrap();
    let (app, _) = open(tmp.path(), &[("shop", SHOP), ("crm", CRM)]).await;
    let report = app.find_relations().await.unwrap();
    assert_eq!((report.found, report.proposed), (5, 5));
    let waiting = |app: &App| app.review.list().into_iter().filter(|p| p.kind == ProposalKind::Relationship && p.status == Status::Pending).collect::<Vec<_>>();
    let across = waiting(&app).into_iter().find(|p| p.subject.starts_with("crm") && p.object.starts_with("shop")).unwrap();
    assert!(across.flags.contains(&"two sources".to_string()) && across.object.ends_with("customer_number"), "{across:?}");
    // The evidence has numbers and names, never a value.
    assert!(across.evidence.iter().all(|e| !e.detail.contains("K-7")));

    // One is approved, one rejected; neither is asked again.
    let no = waiting(&app).into_iter().find(|p| p.subject.ends_with("product_id")).unwrap();
    app.decide(&no.id, false, "ann", None, None).unwrap();
    app.publish_now(&across.id, "ann").await.unwrap();
    let again = app.find_relations().await.unwrap();
    assert_eq!((again.found, again.proposed, waiting(&app).len()), (5, 0, 3));
    assert!(app.relations.progress().last.is_some_and(|l| l.found == 5) && !app.relations.progress().running);

    let [r] = &app.relations()[..] else { panic!("{:?}", app.relations()) };
    assert!(!r.declared);
    // Each of the two tables shows it, and only what waits for it.
    for t in [&r.from.table, &r.to.table] {
        assert_eq!(app.relations_of(t).iter().map(|x| &x.from_iri).collect::<Vec<_>>(), [&r.from_iri]);
        assert!(app.waiting_relations(Some(t)).len() <= app.waiting_relations(None).len());
    }
    assert_eq!((app.relations_count(), app.waiting_relations(None).len()), (1, 3));
    assert!(app.likely_relations(None).iter().all(|p| p.confidence >= 0.85));
    let rows = app.engine.sql(&r.sql.replace("LIMIT 100", "LIMIT 100000"), &Default::default(), 100_000, false).await.unwrap_or_else(|e| panic!("{e:#}\n{}", r.sql));
    let name = rows.columns.iter().position(|c| c == "name").unwrap();
    assert_eq!(rows.rows.len(), 2500);
    assert!(rows.rows.iter().filter(|r| !r[name].is_null()).count() > 1800);

    let (from, to) = (r.from_iri.clone(), r.to_iri.clone());
    assert!(app.propose_relation(&from, &to, &vec![], "ann").is_err());
    let gone = app.propose_unrelate(&from, &to, None, "ann").unwrap();
    app.publish_now(&gone.id, "ann").await.unwrap();
    assert!(app.relations().is_empty());
    // A person took it back: only a person brings it back.
    assert_eq!(app.find_relations().await.unwrap().proposed, 0);
    let back = app.propose_relation(&from, &to, &vec![], "ann").unwrap();
    app.publish_now(&back.id, "ann").await.unwrap();
    assert_eq!(app.relations().len(), 1);
}

/// PostgreSQL makes the same marks as this program, or nothing would ever match. Runs when
/// INVARIANT_TEST_PG_OWNER holds the URL of an empty test server and a user who may create
/// schemas there.
#[tokio::test(flavor = "multi_thread")]
async fn postgres_makes_the_same_marks() {
    use invariant_query::marks::{KEEP, Look, Pick, mark};
    let Some(url) = std::env::var("INVARIANT_TEST_PG_OWNER").ok().filter(|s| !s.is_empty()) else {
        eprintln!("INVARIANT_TEST_PG_OWNER not set: skipping");
        return;
    };
    let (db, connection) = tokio_postgres::connect(&url, tokio_postgres::NoTls).await.unwrap();
    tokio::spawn(connection);
    db.batch_execute(
        "DROP SCHEMA IF EXISTS inv_marks CASCADE; CREATE SCHEMA inv_marks; CREATE TABLE inv_marks.t (\"I d\" bigint, code varchar(20), u uuid);
        INSERT INTO inv_marks.t VALUES (7, ' Zürich ', '6F9619FF-8B86-D011-B42D-00C04FC964FF'), (8, 'zürich', NULL), (8, NULL, NULL);",
    )
    .await
    .unwrap();
    let app = App::open(None, "https://example.test/").unwrap();
    let st = app
        .upsert_source(serde_json::from_value(json!({"id": "pg", "kind": "postgres", "title": "pg", "domain": "pg", "settings": {"url": url}, "schemas": ["inv_marks"]})).unwrap(), None)
        .await
        .unwrap();
    assert!(st.connected, "{:?}", st.error);
    let src = app.engine.source("pg").unwrap();
    let table = app.source_meta("pg").unwrap().tables[0].table.clone();
    let read = async |columns: &[&str], look: Look| src.marks(&table, &columns.iter().map(|c| Pick::one(*c, KEEP)).collect::<Vec<_>>(), &look).await.unwrap().unwrap();
    let mut numbers = vec![(mark("7"), 1), (mark("8"), 2)];
    numbers.sort_unstable();
    let all = read(&["I d", "code", "u"], Look::default()).await;
    assert_eq!((all.rows, all.marks), (3, vec![numbers, vec![(mark("zürich"), 2)], vec![(mark("6f9619ff-8b86-d011-b42d-00c04fc964ff"), 1)]]));
    // The smallest, and what was asked for.
    let (small, large) = (mark("7").min(mark("8")), mark("7").max(mark("8")));
    let some = async |these: &[u64]| {
        src.marks(&table, &[Pick::one("I d", 1)], &Look { these: these.iter().copied().collect(), below: Some(small + 1), rows: None })
            .await
            .unwrap()
            .unwrap()
            .marks
            .remove(0)
            .into_iter()
            .map(|m| m.0)
            .collect::<Vec<_>>()
    };
    assert_eq!((some(&[]).await, some(&[large, mark("9")]).await), (vec![small], vec![small, large]));
    assert_eq!(read(&["I d"], Look { rows: Some(1), ..Default::default() }).await.rows, 1);
    db.batch_execute("DROP SCHEMA inv_marks CASCADE").await.unwrap();
}

/// A large company: many areas with tables of the same kind. `TABLES=3000` tries more of them.
#[tokio::test(flavor = "multi_thread")]
async fn thousands_of_tables() {
    let areas = std::env::var("TABLES").ok().and_then(|n| n.parse::<usize>().ok()).unwrap_or(300) / 6;
    let schema: String = (0..areas)
        .map(|a| {
            format!(
                "
a{a}_customers {}: id key, a{a}_customer_number code:C{a}-, name text, country word, city word, phone text, status word
a{a}_products {}: id key, name text, color word, size 1-50, price money, stock 0-900
a{a}_stores {}: id key, name text, country word, opened date, manager text
a{a}_orders {}: id key, a{a}_customer_id >a{a}_customers.id, a{a}_store_id >a{a}_stores.id, day date, status word, total money
a{a}_order_lines {}: id key, a{a}_order_id >a{a}_orders.id, a{a}_product_id >a{a}_products.id, quantity 1-9, price money, discount 0-30
a{a}_tickets {}: id key, a{a}_customer_number >a{a}_customers.a{a}_customer_number, subject text, priority 1-5, opened date",
                200 + a % 90,
                80 + a % 50,
                20 + a % 30,
                400 + a % 200,
                700 + a % 300,
                150 + a % 60
            )
        })
        .collect::<String>()
        .replace("\n\n", "\n");
    let tmp = tempfile::tempdir().unwrap();
    let start = std::time::Instant::now();
    let (app, truth) = open(tmp.path(), &[("dwh", &schema)]).await;
    println!("connected in {:?}", start.elapsed());
    let (found, r) = app.look_for_relations(&["dwh".to_string()], false).await.unwrap();
    let found: BTreeSet<(String, String)> = found.iter().map(|f| (short(&f.from), short(&f.to))).collect();
    let right = found.intersection(&truth).count();
    println!(
        "{} tables, {} columns: {right} of {} found, {} wrong in {} ms; {:?}",
        r.tables,
        r.columns,
        truth.len(),
        found.len() - right,
        r.millis,
        found.difference(&truth).take(5).collect::<Vec<_>>()
    );
    assert_eq!((r.tables, r.skipped, r.left), (areas * 6, 0, 0), "{:?}", r.why);
    assert!(right * 100 >= truth.len() * 95 && (found.len() - right) * 100 <= found.len() * 2);
}
