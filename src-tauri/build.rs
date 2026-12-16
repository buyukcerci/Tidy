//! Bakes an optional default Google OAuth client into the binary.
//!
//! Set either TIDY_GOOGLE_CLIENT_FILE (path to the downloaded
//! client_secret*.json) or both TIDY_GOOGLE_CLIENT_ID and
//! TIDY_GOOGLE_CLIENT_SECRET when building. Without them Tidy builds with no
//! default client and the setup wizard asks for one. The values never go into
//! the repository.

use std::env;
use std::fs;

fn read_client_file(path: &str) -> (String, String) {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("TIDY_GOOGLE_CLIENT_FILE: cannot read {path}: {error}"));
    let json: serde_json::Value = serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("TIDY_GOOGLE_CLIENT_FILE: {path} is not JSON: {error}"));
    let section = json.get("installed").unwrap_or_else(|| {
        panic!("TIDY_GOOGLE_CLIENT_FILE: {path} is not a Desktop app client (no \"installed\" section)")
    });
    let field = |name: &str| {
        section
            .get(name)
            .and_then(|value| value.as_str())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| panic!("TIDY_GOOGLE_CLIENT_FILE: {path} has no {name}"))
    };
    (field("client_id"), field("client_secret"))
}

fn main() {
    println!("cargo:rerun-if-env-changed=TIDY_GOOGLE_CLIENT_FILE");
    println!("cargo:rerun-if-env-changed=TIDY_GOOGLE_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=TIDY_GOOGLE_CLIENT_SECRET");

    let builtin = match env::var("TIDY_GOOGLE_CLIENT_FILE") {
        Ok(path) if !path.trim().is_empty() => {
            println!("cargo:rerun-if-changed={path}");
            Some(read_client_file(path.trim()))
        }
        _ => match (
            env::var("TIDY_GOOGLE_CLIENT_ID"),
            env::var("TIDY_GOOGLE_CLIENT_SECRET"),
        ) {
            (Ok(id), Ok(secret)) if !id.trim().is_empty() && !secret.trim().is_empty() => {
                Some((id.trim().to_string(), secret.trim().to_string()))
            }
            _ => None,
        },
    };

    if let Some((client_id, client_secret)) = builtin {
        println!("cargo:rustc-env=TIDY_BUILTIN_CLIENT_ID={client_id}");
        println!("cargo:rustc-env=TIDY_BUILTIN_CLIENT_SECRET={client_secret}");
    }

    tauri_build::build()
}
