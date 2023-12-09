use std::{
    ffi::CString,
    path::{Path, PathBuf},
    str::FromStr,
};

use anyhow::{anyhow, Context, Result};
use reqwest::header::ACCEPT;
use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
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
struct ManifestList {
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
enum ImageManifest {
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
struct RegistryClient {
    client: reqwest::Client,
    jwt: JWT,
    image_name: String,
    image_tag: String,
    default_manifest_header: String,
}

impl RegistryClient {
    async fn download_manifest(
        &self,
        manifest_header: &str,
        image_digest: Option<&str>,
    ) -> Result<ImageManifest> {
        let RegistryClient {
            client,
            jwt: JWT { token, .. },
            image_name,
            image_tag,
            ..
        } = self;
        let manifest_url = format!(
            "https://registry-1.docker.io/v2/{}/manifests/{}",
            image_name,
            image_digest.unwrap_or(image_tag)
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

    async fn download_layer_digests(&self, manifest: ImageManifest) -> Result<Vec<String>> {
        let RegistryClient {
            client,
            jwt: JWT { token, .. },
            image_name,
            default_manifest_header,
            ..
        } = self;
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
                let ImageManifest::Single(Manifest { layers, .. }) = download_manifest(
                    client,
                    token,
                    image_name,
                    &digest,
                    &mediaType.unwrap_or(default_manifest_header.to_string()),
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

    async fn pull_image_layers(
        &self,
        root_path: impl AsRef<Path>,
        blob_digests: Vec<String>,
    ) -> Result<()> {
        let base_image_blob_url = reqwest::Url::from_str(&format!(
            "https://registry-1.docker.io/v2/{}/blobs/",
            self.image_name
        ))
        .with_context(|| "Parsing registry API URL for downloading blobs")?;
        let root_path = root_path.as_ref().to_owned();
        let mut set = JoinSet::new();
        for blob in blob_digests {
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

const SUPPORTED_IMAGE_ARCHS: [&str; 5] = ["amd", "amd64", "arm", "arm64", "x86"];
const SUPPORTED_IMAGE_OS: [&str; 1] = ["linux"];

// Usage: your_docker.sh run <image> <command> <arg1> <arg2> ...
#[tokio::main]
async fn main() -> Result<()> {
    let (image_name, image_tag, command, command_args) =
        parse_args().with_context(|| "Parsing args failed")?;

    let client = reqwest::Client::new();

    let jwt: JWT = get_token(&client, &image_name).await?;

    let accept_header_manifest_v2 = "application/vnd.docker.distribution.manifest.v2+json";

    let registry_client = RegistryClient {
        client,
        jwt,
        image_name,
        image_tag,
        default_manifest_header: accept_header_manifest_v2.to_string(),
    };

    let manifest = registry_client
        .download_manifest(accept_header_manifest_v2, None)
        .await?;

    let blob_digests: Vec<String> = registry_client.download_layer_digests(manifest).await?;

    let child_root_dir_path = PathBuf::from("mydocker_root");
    create_root(&child_root_dir_path).with_context(|| "Initial root directory setup")?;

    registry_client
        .pull_image_layers(&child_root_dir_path, blob_digests)
        .await?;

    run_sandbox(&child_root_dir_path, &command, &command_args).cleanup(child_root_dir_path)
}

fn run_sandbox(root_path: impl AsRef<Path>, command: &str, command_args: &[String]) -> Result<()> {
    let root_path = root_path.as_ref();

    copy_binary(&root_path, &command)?;

    sandbox_files(&root_path)?;

    sandbox_processes()?;

    if let Some(child_exit_code) = run_command(&command, &command_args)?.status.code() {
        std::process::exit(child_exit_code)
    }
    Ok(())
}

trait Cleanup<T> {
    fn cleanup(self, root_path: impl AsRef<Path>) -> Result<T>;
}

impl<T> Cleanup<T> for Result<T> {
    fn cleanup(self, root_path: impl AsRef<Path>) -> Result<T> {
        let root_path = root_path.as_ref();
        match std::fs::remove_dir_all(root_path) {
            Ok(_) => self,
            Err(err) => self
                .with_context(|| err)
                .with_context(|| "Removing mydocker root"),
        }
    }
}

fn parse_args() -> Result<(String, String, String, Vec<String>)> {
    let mut args = std::env::args().skip(2);

    let Some(image_name_and_tag) = args.next() else {
        return Err(anyhow!(
            "Too few arguments. 2nd argument should be the image to pull. Got: {:?}",
            std::env::args()
        ));
    };
    let mut parts = image_name_and_tag.split(':');
    let Some(image_name) = parts.next() else {
        return Err(anyhow!("Image specifier must contain a name and a tag split by ':', ex. 'ubuntu:latest'. Actual specifier: {image_name_and_tag}"));
    };
    let image_name = if image_name.contains('/') {
        image_name.to_string()
    } else {
        format!("library/{image_name}")
    };
    let image_tag = parts.next().unwrap_or("latest").to_string();
    let Some(command) = args.next() else {
        return Err(anyhow!(
            "Too few arguments. 3rd argument should be the command to run. Got: {:?}",
            std::env::args()
        ));
    };
    let command_args: Vec<String> = args.collect();
    if command_args.len() < 1 {
        return Err(anyhow!("Too few arguments. 4th and more arguments should be the arguments to the command. Got: {:?}", std::env::args()));
    };

    Ok((image_name, image_tag, command, command_args))
}

fn create_root(root_path: impl AsRef<Path>) -> Result<()> {
    let root_path = root_path.as_ref();
    if !root_path.exists() {
        std::fs::create_dir(root_path).with_context(|| "Creating root directory for mydocker")?;
    }
    let dev = root_path.join("dev");

    // Create /dev/null
    if !dev.exists() {
        std::fs::create_dir(&dev)
            .with_context(|| "Creating dev directory in the root directory of mydocker")?;
    }

    let null = dev.join("null");
    if !null.exists() {
        std::fs::File::create(null)
            .with_context(|| "Creating null file in /dev/ of root directory of mydocker")?;
    }
    Ok(())
}

fn sandbox_files(root_path: impl AsRef<Path>) -> Result<()> {
    let root_path = root_path.as_ref();
    let chroot_path = CString::new(
        root_path
            .to_str()
            .expect("Programmer error - child process root directory path must be valid UTF-8"),
    )?;
    let chroot_success_code = unsafe { libc::chroot(chroot_path.as_ptr()) };
    if chroot_success_code != 0 {
        let os_err = std::io::Error::last_os_error();
        return Err(anyhow!("chroot failed, last OS error: {}", os_err));
    }
    Ok(())
}

fn sandbox_processes() -> Result<()> {
    let unshare_success_code = unsafe { libc::unshare(libc::CLONE_NEWPID) };
    if unshare_success_code != 0 {
        let os_err = std::io::Error::last_os_error();
        return Err(anyhow!("unshare failed, last OS error: {}", os_err));
    }
    Ok(())
}

fn run_command(command: &str, command_args: &[String]) -> Result<std::process::Output> {
    let output = std::process::Command::new(command)
        .args(command_args)
        .output()
        .with_context(|| format!("Tried running {} with args: {:?}", command, command_args))?;

    let std_out = std::str::from_utf8(&output.stdout)?.trim();
    println!("{}", std_out);
    let std_err = std::str::from_utf8(&output.stderr)?.trim();
    eprintln!("{}", std_err);
    Ok(output)
}

fn copy_binary(root_path: impl AsRef<Path>, command: &str) -> Result<()> {
    let root_path = root_path.as_ref();
    let bin_target = root_path.join(
        command
            .strip_prefix("/")
            .ok_or_else(|| anyhow!("Binary must start with '/'. Binary path: {}", command))?,
    );
    std::fs::create_dir_all(
        bin_target
            .parent()
            .ok_or_else(|| anyhow!("No parent dir for target: {}", bin_target.display()))?,
    )?;
    std::fs::copy(command, &bin_target)
        .with_context(|| {
            format!(
                "Copying binary to mydocker root. Target: {}",
                bin_target.display()
            )
        })
        .map(|_| ())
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

async fn download_manifest(
    client: &reqwest::Client,
    token: &str,
    image_name: &str,
    image_tag_or_digest: &str,
    accept_header: &str,
) -> Result<ImageManifest> {
    let manifest_url =
        format!("https://registry-1.docker.io/v2/{image_name}/manifests/{image_tag_or_digest}");
    let manifest_url =
        reqwest::Url::from_str(&manifest_url).with_context(|| "Building image manifest GET URL")?;
    let manifest_res = client
        .get(manifest_url)
        .bearer_auth(token)
        .header(ACCEPT, accept_header)
        .send()
        .await
        .with_context(|| "Getting image manifest")?;
    manifest_res
        .json::<ImageManifest>()
        .await
        .with_context(|| "Parsing image manifest response body")
}

async fn download_layer_digests(
    client: &reqwest::Client,
    token: &str,
    image_name: &str,
    accept_header: &str,
    manifest: ImageManifest,
) -> Result<Vec<String>> {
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
                .with_context(|| "Manifest list does not contain supported arch+os combination")?;
            let ImageManifest::Single(Manifest { layers, .. }) = download_manifest(
                client,
                token,
                image_name,
                &digest,
                &mediaType.unwrap_or(accept_header.to_string()),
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

async fn download_decode_and_unpack_layer_blob(
    client: reqwest::Client,
    token: String,
    root_path: impl AsRef<Path>,
    image_blob_url: reqwest::Url,
) -> Result<()> {
    let res = client
        .get(image_blob_url.as_ref())
        .bearer_auth(token)
        .send()
        .await
        .with_context(|| format!("Blob download error. Blob URL: {}", image_blob_url))?;

    let res = res
        .error_for_status()
        .with_context(|| format!("Blob download error. Blob URL: {}", image_blob_url))?;
    let bytes = res
        .bytes()
        .await
        .with_context(|| format!("Could not read body bytes for blob URL: {}", image_blob_url))?;
    let decoded = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
    let mut archive = tar::Archive::new(decoded);
    archive
        .unpack(root_path)
        .with_context(|| format!("Could not unpack layer. Blob URL: {}", image_blob_url))?;
    Ok(())
}

async fn pull_image_layers(
    client: &reqwest::Client,
    token: &str,
    image_name: &str,
    root_path: impl AsRef<Path>,
    blob_digests: Vec<String>,
) -> Result<()> {
    let base_image_blob_url = reqwest::Url::from_str(&format!(
        "https://registry-1.docker.io/v2/{image_name}/blobs/"
    ))
    .with_context(|| "Parsing registry API URL for downloading blobs")?;
    let root_path = root_path.as_ref().to_owned();
    let mut set = JoinSet::new();
    for blob in blob_digests {
        let image_blob_url = base_image_blob_url
            .join(&blob.replace(":", "%3A"))
            .with_context(|| "Blob URL parse error")?;
        set.spawn(download_decode_and_unpack_layer_blob(
            client.clone(),
            token.to_string(),
            root_path.clone(),
            image_blob_url,
        ));
    }

    while let Some(join_res) = set.join_next().await {
        join_res
            .with_context(|| "Error joining blob download futures")?
            .with_context(|| "Blob download error")?;
    }
    Ok(())
}
