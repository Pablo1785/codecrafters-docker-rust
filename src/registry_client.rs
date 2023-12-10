use std::{path::Path, str::FromStr};

use anyhow::{Context, Result};
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

const SUPPORTED_IMAGE_ARCHS: [&str; 5] = ["amd", "amd64", "arm", "arm64", "x86"];
const SUPPORTED_IMAGE_OS: [&str; 1] = ["linux"];

#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    schemaVersion: u8,
    mediaType: String,
    config: Config,
    layers: Vec<Layer>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Config {
    mediaType: String,
    size: u64,
    digest: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct Layer {
    mediaType: String,
    size: u64,
    digest: String,
    urls: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ManifestList {
    schemaVersion: u8,
    mediaType: String,
    manifests: Vec<ManifestListEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestListEntry {
    mediaType: Option<String>,
    digest: String,
    size: u64,
    platform: Platform,
}

#[derive(Debug, Serialize, Deserialize)]
struct Platform {
    architecture: String,
    os: String,

    os_version: Option<String>,
    os_features: Option<Vec<String>>,
    variant: Option<String>,
    features: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ImageManifest {
    Single(Manifest),
    List(ManifestList),
}

#[derive(Debug, Deserialize, Clone)]
struct JWT {
    token: String,
    access_token: String,
    expires_in: u64,
    issued_at: String,
}

#[derive(Debug, Clone)]
pub struct RegistryClient {
    client: reqwest::Client,
    jwt: JWT,
    pub image_name: String,
    pub image_tag: String,
    pub default_manifest_header: String,
}

impl RegistryClient {
    pub async fn build_for_image(
        image_name: &str,
        image_tag: &str,
        default_manifest_header: &str,
    ) -> Result<Self> {
        let client = reqwest::Client::new();

        let jwt: JWT = get_token(&client, &image_name).await?;

        let registry_client = RegistryClient {
            client,
            jwt,
            image_name: image_name.to_string(),
            image_tag: image_tag.to_string(),
            default_manifest_header: default_manifest_header.to_string(),
        };
        return Ok(registry_client);
    }

    /// Downloads the image manifest using this RegistryClient's default manifest header and image tag
    pub async fn download_default_manifest(&self) -> Result<ImageManifest> {
        self.download_manifest(&self.default_manifest_header, &self.image_tag)
            .await
    }

    async fn download_manifest(
        &self,
        manifest_header: &str,
        image_tag_or_digest: &str,
    ) -> Result<ImageManifest> {
        let RegistryClient {
            client,
            jwt: JWT { token, .. },
            image_name,
            ..
        } = self;
        let manifest_url = format!(
            "https://registry-1.docker.io/v2/{}/manifests/{}",
            image_name, image_tag_or_digest
        );
        let manifest_url = reqwest::Url::from_str(&manifest_url)
            .with_context(|| "Building image manifest GET URL")?;
        let manifest_res = client
            .get(manifest_url)
            .bearer_auth(token)
            .header(ACCEPT, manifest_header)
            .send()
            .await
            .with_context(|| "Getting image manifest")?;
        manifest_res
            .json::<ImageManifest>()
            .await
            .with_context(|| "Parsing image manifest response body")
    }

    pub async fn download_layer_digests(&self, manifest: ImageManifest) -> Result<Vec<String>> {
        let layers: Vec<Layer> = match manifest {
            ImageManifest::Single(Manifest { layers, .. }) => layers,
            ImageManifest::List(ManifestList { manifests, .. }) => {
                let ManifestListEntry {
                    mediaType, digest, ..
                } = manifests
                    .into_iter()
                    .find(
                        |ManifestListEntry {
                             platform:
                                 Platform {
                                     architecture, os, ..
                                 },
                             ..
                         }| {
                            SUPPORTED_IMAGE_ARCHS.contains(&architecture.as_str())
                                && SUPPORTED_IMAGE_OS.contains(&os.as_str())
                        },
                    )
                    .with_context(|| {
                        "Manifest list does not contain supported arch+os combination"
                    })?;
                let ImageManifest::Single(Manifest { layers, .. }) = self
                    .download_manifest(
                        &mediaType.unwrap_or(self.default_manifest_header.to_string()),
                        &digest,
                    )
                    .await
                    .with_context(|| "Downloading platform specific image manifest")?
                else {
                    panic!("Downloading platform specific image manifest from the ManifestList returned another ManifestList. It should have returned a single Manifest instead.")
                };
                layers
            }
        };

        let blob_digests: Vec<String> = layers
            .into_iter()
            .map(|Layer { digest, .. }| digest)
            .collect();
        Ok(blob_digests)
    }

    pub async fn pull_image_layers(
        &self,
        root_path: impl AsRef<Path>,
        layer_digests: Vec<String>,
    ) -> Result<()> {
        let base_image_blob_url = reqwest::Url::from_str(&format!(
            "https://registry-1.docker.io/v2/{}/blobs/",
            self.image_name
        ))
        .with_context(|| "Parsing registry API URL for downloading blobs")?;
        let root_path = root_path.as_ref().to_owned();
        let mut set = JoinSet::new();
        for blob in layer_digests {
            let image_blob_url = base_image_blob_url
                .join(&blob.replace(":", "%3A"))
                .with_context(|| "Blob URL parse error")?;
            set.spawn(
                self.clone()
                    .download_decode_and_unpack_layer_blob(root_path.clone(), image_blob_url),
            );
        }

        while let Some(join_res) = set.join_next().await {
            join_res
                .with_context(|| "Error joining blob download futures")?
                .with_context(|| "Blob download error")?;
        }
        Ok(())
    }

    async fn download_decode_and_unpack_layer_blob(
        self,
        root_path: impl AsRef<Path>,
        image_blob_url: reqwest::Url,
    ) -> Result<()> {
        let RegistryClient {
            client,
            jwt: JWT { token, .. },
            ..
        } = self;
        let res = client
            .get(image_blob_url.as_ref())
            .bearer_auth(token)
            .send()
            .await
            .with_context(|| format!("Blob download error. Blob URL: {}", image_blob_url))?;

        let res = res
            .error_for_status()
            .with_context(|| format!("Blob download error. Blob URL: {}", image_blob_url))?;
        let bytes = res.bytes().await.with_context(|| {
            format!("Could not read body bytes for blob URL: {}", image_blob_url)
        })?;
        let decoded = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        let mut archive = tar::Archive::new(decoded);
        archive
            .unpack(root_path)
            .with_context(|| format!("Could not unpack layer. Blob URL: {}", image_blob_url))?;
        Ok(())
    }
}

async fn get_token(client: &reqwest::Client, image_name: &str) -> Result<JWT> {
    let auth_url = format!("https://auth.docker.io/token?service=registry.docker.io&scope=repository:{image_name}:pull");
    let token_res = client
        .get(auth_url)
        .send()
        .await
        .with_context(|| "Getting JWT token")?;
    token_res
        .json()
        .await
        .with_context(|| "Parsing JWT response body")
}
