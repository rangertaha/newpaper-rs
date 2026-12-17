// Embeds every resources/stopwords/stopwords-XX.txt file, so the binary
// needs no data files at run time.
use std::{env, fs, path::Path};

fn main() {
    // Read when the script runs: a build script compiled in another checkout
    // sharing the target folder would otherwise read that checkout.
    let root = env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let dir = Path::new(&root).join("resources/stopwords");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut langs: Vec<String> = fs::read_dir(&dir)
        .expect("resources/stopwords")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let code = name.strip_prefix("stopwords-")?.strip_suffix(".txt")?;
            (code.len() == 2).then(|| code.to_string())
        })
        .collect();
    langs.sort();
    let mut out = String::from("pub(crate) static STOPWORD_FILES: &[(&str, &str)] = &[\n");
    for l in &langs {
        out.push_str(&format!(
            "    (\"{l}\", include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/resources/stopwords/stopwords-{l}.txt\"))),\n"
        ));
    }
    out.push_str("];\n");
    let dest = Path::new(&env::var("OUT_DIR").unwrap()).join("stopwords.rs");
    fs::write(dest, out).unwrap();

    // gRPC code of newspaperd, compiled without protoc, with serde derives
    // for the JSON form of the same messages.
    #[cfg(feature = "client")]
    {
        println!("cargo:rerun-if-changed=proto/newspaperd.proto");
        let fds =
            protox::compile(["proto/newspaperd.proto"], ["proto"]).expect("proto/newspaperd.proto");
        tonic_prost_build::configure()
            .build_server(cfg!(feature = "daemon"))
            .type_attribute(".", "#[derive(serde::Serialize, serde::Deserialize)]")
            .type_attribute(".", "#[serde(default)]")
            // JSON leaves out empty and zero fields: smaller replies, and
            // `#[serde(default)]` reads them back.
            .field_attribute(
                ".",
                "#[serde(skip_serializing_if = \"crate::client::is_default\")]",
            )
            .compile_fds(fds)
            .expect("gRPC code generation");
    }
}
