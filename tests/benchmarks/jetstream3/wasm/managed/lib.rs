//! Run one upstream managed workload, including compilation and startup.
#![forbid(unsafe_code)]

use std::fmt::Write;

use jillclimb_benchmarks::Suite;

const DART: &[(&str, &str)] = &[
    ("jsModule", "flute.todomvc.dart2wasm.mjs"),
    ("wasmBinary", "flute.todomvc.dart2wasm.wasm"),
];
const KOTLIN: &[(&str, &str)] = &[
    ("skikoJsModule", "skiko.mjs"),
    ("skikoWasmBinary", "skiko.wasm"),
    (
        "composeJsModule",
        "compose-benchmarks-benchmarks.uninstantiated.mjs",
    ),
    ("composeWasmBinary", "compose-benchmarks-benchmarks.wasm"),
    ("inputImageCompose", "compose-multiplatform.png"),
    ("inputImageCat", "example1_cat.jpg"),
    (
        "inputImageComposeCommunity",
        "example1_compose-community-primary.png",
    ),
    ("inputFontItalic", "jetbrainsmono_italic.ttf"),
    ("inputFontRegular", "jetbrainsmono_regular.ttf"),
];
const DOTNET: &[(&str, &str)] = &[
    ("dotnetUrl", "dotnet.js"),
    ("dotnetNativeUrl", "dotnet.native.js"),
    ("dotnetRuntimeUrl", "dotnet.runtime.js"),
    ("wasmBinaryUrl", "dotnet.native.wasm"),
    ("icuCustomUrl", "icudt_CJK.dat"),
    (
        "dllCollectionsConcurrentUrl",
        "System.Collections.Concurrent.wasm",
    ),
    ("dllCollectionsUrl", "System.Collections.wasm"),
    (
        "dllComponentModelPrimitivesUrl",
        "System.ComponentModel.Primitives.wasm",
    ),
    (
        "dllComponentModelTypeConverterUrl",
        "System.ComponentModel.TypeConverter.wasm",
    ),
    ("dllDrawingPrimitivesUrl", "System.Drawing.Primitives.wasm"),
    ("dllDrawingUrl", "System.Drawing.wasm"),
    ("dllIOPipelinesUrl", "System.IO.Pipelines.wasm"),
    ("dllLinqUrl", "System.Linq.wasm"),
    ("dllMemoryUrl", "System.Memory.wasm"),
    ("dllObjectModelUrl", "System.ObjectModel.wasm"),
    ("dllPrivateCorelibUrl", "System.Private.CoreLib.wasm"),
    (
        "dllRuntimeInteropServicesJavaScriptUrl",
        "System.Runtime.InteropServices.JavaScript.wasm",
    ),
    ("dllTextEncodingsWebUrl", "System.Text.Encodings.Web.wasm"),
    ("dllTextJsonUrl", "System.Text.Json.wasm"),
    ("dllAppUrl", "dotnet.wasm"),
];

/// Execute the driver's entire first iteration with local preloads.
///
/// # Panics
/// The case is unknown or the pinned driver has changed.
pub fn run(suite: &mut Suite, case: &str) {
    let mut script = include_str!("shell.js").to_owned();
    let (driver, assets, preloads, result, note) = match case {
        "Dart-flute-todomvc-wasm" => (
            "Dart",
            "Dart/build".to_owned(),
            DART,
            include_str!("lib_cases/dart.raw.js"),
            "100 frames with local Dart module, all five final reports required",
        ),
        "Kotlin-compose-wasm" => (
            "Kotlin-compose",
            "Kotlin-compose/build".to_owned(),
            KOTLIN,
            include_str!("lib_cases/compose.raw.js"),
            "local Compose and Skiko modules, all seven workloads and frame counts checked",
        ),
        "dotnet-aot-wasm" | "dotnet-interp-wasm" => {
            // The managed task returns no image or checksum. The driver must
            // finish the batch and ray trace before we check its exports.
            let flavor = if case == "dotnet-aot-wasm" {
                "aot"
            } else {
                "interp"
            };
            script.push_str(&suite.read(&format!("wasm/dotnet/{flavor}.js")));
            (
                "wasm/dotnet",
                format!("wasm/dotnet/build-{flavor}/wwwroot/_framework"),
                DOTNET,
                include_str!("lib_cases/interop.raw.js"),
                "local .NET modules, await the upstream managed task including RayTracer",
            )
        }
        _ => panic!("unknown managed workload {case}"),
    };
    let mut paths = Vec::new();
    for (key, file) in preloads {
        let path = format!("{assets}/{file}");
        writeln!(
            script,
            include_str!("lib_cases/preload.js.in"),
            key = key,
            file = file
        )
        .unwrap();
        if matches!(file.rsplit('.').next(), Some("mjs" | "js")) {
            script.push_str(&module(file, &suite.read(&path)));
        } else {
            paths.push((*file, path));
        }
    }
    script.push_str(&suite.read(&format!("{driver}/benchmark.js")));
    writeln!(script, include_str!("lib_cases/run.js.in"), result = result).unwrap();
    let buffers: Vec<_> = paths
        .iter()
        .map(|(key, path)| (*key, path.as_str()))
        .collect();
    suite.run_wasm(case, &script, &buffers, note);
}

// Expose the generated ES module entry points to the upstream driver within
// a Script realm. No module imports may access the filesystem or network.
fn module(file: &str, source: &str) -> String {
    let mut body = source.replace("import.meta", "moduleMeta");
    let exports = if let Some((prefix, names)) = body.rsplit_once("export{") {
        let (names, _) = names.split_once('}').expect("named exports");
        let names = names
            .split(',')
            .map(|s| {
                let (name, alias) = s.split_once(" as ").expect("generated export");
                format!("{alias}:{name}")
            })
            .collect::<Vec<_>>()
            .join(",");
        body.truncate(prefix.len());
        names
    } else if let Some((prefix, tail)) = body.split_once("export default ") {
        let (name, tail) = tail.split_once(';').expect("default export");
        let exports = format!("default:{name}");
        body = format!("{prefix}{tail}").replace("export const ", "const ");
        exports
    } else {
        body = body
            .replace("export async function ", "async function ")
            .replace("export const ", "const ");
        if file.starts_with("flute.") {
            "compile"
        } else {
            "instantiate"
        }
        .to_owned()
    };
    format!(
        include_str!("lib_cases/load_module.js.in"),
        file = file,
        body = body,
        exports = exports
    )
}
