//! The contract of the HTTP API, generated from the routes themselves. A route is registered and
//! described by the same line, and what it takes is read from the signature of its handler, so
//! the document cannot say something else than the server does.
//!
//! `apps/web/openapi.json` is this document, and the types of the web app's client are generated
//! from it.

use crate::state::{AppState, Caller};
use axum::Json;
use axum::extract::{Path, Query, RawQuery, State};
use axum::handler::Handler;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{MethodFilter, MethodRouter};
use schemars::generate::SchemaSettings;
use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::future::Future;

/// What one method of one path takes and gives.
#[derive(Default)]
pub struct Operation {
    body: Option<Value>,
    body_required: bool,
    query: Option<Value>,
    reply: Option<Value>,
}

/// An argument of a handler.
pub trait Part {
    fn describe(_schemas: &mut SchemaGenerator, _operation: &mut Operation) {}
}

impl<T> Part for State<T> {}
impl<T> Part for Path<T> {}
impl Part for Caller {}
impl Part for tower_sessions::Session {}
impl Part for HeaderMap {}
impl Part for RawQuery {}
impl Part for String {}
impl Part for axum::body::Bytes {}
impl Part for axum::body::Body {}
impl Part for axum::extract::Request {}

impl<T: JsonSchema> Part for Json<T> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
        operation.body = Some(schemas.subschema_for::<T>().into());
        operation.body_required = true;
    }
}

impl<T: JsonSchema> Part for Option<Json<T>> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
        operation.body = Some(schemas.subschema_for::<T>().into());
    }
}

impl<T: JsonSchema> Part for Query<T> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
        // Written out, to list each name of the query as its own parameter.
        operation.query = Some(T::json_schema(schemas).into());
    }
}

/// What a handler gives back.
pub trait Reply {
    fn describe(_schemas: &mut SchemaGenerator, _operation: &mut Operation) {}
}

impl Reply for Response {}
impl Reply for StatusCode {}
impl Reply for &'static str {}

impl<T: JsonSchema> Reply for Json<T> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
        operation.reply = Some(schemas.subschema_for::<T>().into());
    }
}

impl<T: Reply, E> Reply for Result<T, E> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
        T::describe(schemas, operation);
    }
}

pub trait Described<Args> {
    fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation);
}

macro_rules! described {
    ($($a:ident),*) => {
        impl<F, Fut, $($a: Part),*> Described<($($a,)*)> for F
        where
            F: Fn($($a),*) -> Fut,
            Fut: Future,
            Fut::Output: Reply,
        {
            #[allow(unused_variables)]
            fn describe(schemas: &mut SchemaGenerator, operation: &mut Operation) {
                $($a::describe(schemas, operation);)*
                <Fut::Output as Reply>::describe(schemas, operation);
            }
        }
    };
}
described!();
described!(A);
described!(A, B);
described!(A, B, C);
described!(A, B, C, D);
described!(A, B, C, D, E);
described!(A, B, C, D, E, G);

type Describe = fn(&mut SchemaGenerator, &mut Operation);

/// The methods of one path.
pub struct Methods {
    router: MethodRouter<AppState>,
    described: Vec<(&'static str, String, Describe)>,
}

impl Default for Methods {
    fn default() -> Self {
        Methods { router: MethodRouter::new(), described: vec![] }
    }
}

macro_rules! methods {
    ($($name:ident $filter:ident),*) => {
        impl Methods {
            $(pub fn $name<H, T, Args>(mut self, handler: H) -> Methods
            where
                H: Handler<T, AppState> + Described<Args>,
                T: 'static,
            {
                // `invariant::pages_api::preview_view` is called `pages_api_preview_view`.
                let name = std::any::type_name::<H>().split("::").skip(1).collect::<Vec<_>>().join("_");
                self.router = self.router.on(MethodFilter::$filter, handler);
                self.described.push((stringify!($name), name, <H as Described<Args>>::describe));
                self
            })*
        }
        $(pub fn $name<H, T, Args>(handler: H) -> Methods
        where
            H: Handler<T, AppState> + Described<Args>,
            T: 'static,
        {
            Methods::default().$name(handler)
        })*
    };
}
methods!(get GET, post POST, put PUT, delete DELETE);

impl Methods {
    /// Bodies up to this many bytes.
    pub fn at_most(mut self, bytes: usize) -> Methods {
        self.router = self.router.layer(axum::extract::DefaultBodyLimit::max(bytes));
        self
    }

    /// For what is streamed to disk and has its own limit.
    pub fn any_size(mut self) -> Methods {
        self.router = self.router.layer(axum::extract::DefaultBodyLimit::disable());
        self
    }
}

/// A router that knows what it serves.
#[derive(Default)]
pub struct Api {
    router: axum::Router<AppState>,
    paths: Vec<(&'static str, Vec<(&'static str, String, Describe)>)>,
}

impl Api {
    pub fn new() -> Api {
        Api::default()
    }

    pub fn route(mut self, path: &'static str, methods: Methods) -> Api {
        self.router = self.router.route(path, methods.router);
        self.paths.push((path, methods.described));
        self
    }

    pub fn merge(mut self, other: Api) -> Api {
        self.router = self.router.merge(other.router);
        self.paths.extend(other.paths);
        self
    }

    pub fn into_router(self) -> axum::Router<AppState> {
        self.router
    }

    /// OpenAPI 3.1.
    pub fn document(&self) -> Value {
        let settings = SchemaSettings::draft2020_12().with(|s| s.definitions_path = "/components/schemas".into());
        let mut schemas = settings.into_generator();
        let mut paths: BTreeMap<&str, Map<String, Value>> = BTreeMap::new();
        for (path, methods) in &self.paths {
            for (method, name, describe) in methods {
                let mut operation = Operation::default();
                describe(&mut schemas, &mut operation);
                let mut parameters: Vec<Value> = path
                    .split('{')
                    .skip(1)
                    .filter_map(|p| p.split('}').next())
                    .map(|p| json!({"name": p.trim_start_matches('*'), "in": "path", "required": true, "schema": {"type": "string"}}))
                    .collect();
                if let Some(query) = &operation.query {
                    let required: Vec<&str> = query["required"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    for (name, schema) in query["properties"].as_object().into_iter().flatten() {
                        parameters.push(json!({"name": name, "in": "query", "required": required.contains(&name.as_str()), "schema": schema}));
                    }
                }
                let reply = operation.reply.map_or_else(|| json!({"description": "OK"}), |schema| json!({"description": "OK", "content": {"application/json": {"schema": schema}}}));
                let mut described = json!({"operationId": name, "responses": {"200": reply}});
                if !parameters.is_empty() {
                    described["parameters"] = parameters.into();
                }
                if let Some(schema) = operation.body {
                    described["requestBody"] = json!({"required": operation.body_required, "content": {"application/json": {"schema": schema}}});
                }
                paths.entry(path).or_default().insert((*method).into(), described);
            }
        }
        let components: Map<String, Value> = schemas.take_definitions(true);
        json!({
            "openapi": "3.1.0",
            "info": {"title": "Invariant", "version": env!("CARGO_PKG_VERSION")},
            "paths": paths,
            "components": {"schemas": components, "securitySchemes": {"token": {"type": "http", "scheme": "bearer"}}},
            "security": [{"token": []}],
        })
    }
}

#[cfg(test)]
mod tests {
    /// `apps/web/openapi.json` is what the server serves. After a change to the API, write it
    /// again with `UPDATE_OPENAPI=1 bun run test openapi` and `bun run api-types`.
    #[test]
    fn openapi_is_what_the_routes_say() {
        let generated = serde_json::to_string_pretty(&crate::api_routes().document()).unwrap() + "\n";
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/openapi.json");
        if std::env::var_os("UPDATE_OPENAPI").is_some() {
            std::fs::write(&file, &generated).unwrap();
        }
        assert!(std::fs::read_to_string(&file).unwrap_or_default() == generated, "apps/web/openapi.json is out of date: UPDATE_OPENAPI=1 bun run test openapi, then bun run api-types");
    }
}
