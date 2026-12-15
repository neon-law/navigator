//! Versioned browser assets that may load from a CDN.

/// Keep a byte-identical local fallback for every CDN script. The SHA-384
/// value is shared between Subresource Integrity and the graph page's CSP.
#[derive(serde::Serialize)]
pub struct CdnScript {
    pub url: &'static str,
    pub local: &'static str,
    pub integrity: &'static str,
}

/// Load Graphology before Sigma. To update, replace the local bytes and
/// vendor manifest entry, update the versioned URL, and calculate the hash
/// with `openssl dgst -sha384 -binary FILE | openssl base64 -A`.
pub const GRAPH_SCRIPTS: [CdnScript; 2] = [
    CdnScript {
        url: "https://cdn.jsdelivr.net/npm/graphology@0.26.0/dist/graphology.umd.min.js",
        local: "/public/vendor/graphology/graphology.umd.min.js",
        integrity: "sha384-YdXPUVLFDJ3oITK7LFAPRyzkOcDK06bb7KRaE8GiQyGLsrvHaLS9Ej/lELMC7aCE",
    },
    CdnScript {
        url: "https://cdn.jsdelivr.net/npm/sigma@3.0.2/dist/sigma.min.js",
        local: "/public/vendor/sigma/sigma.min.js",
        integrity: "sha384-DPqVVIwLfHZ98UMPbPxfthtHyUuc0gd/jdS/udObmiaCBMi97XcvT6JU2zqv0NCj",
    },
];
