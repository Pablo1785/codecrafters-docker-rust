use anyhow::{anyhow, Context, Result};

mod registry_client;
mod sandbox;

use registry_client::RegistryClient;
use sandbox::{Sandbox, Cleanup};

// Usage: your_docker.sh run <image> <command> <arg1> <arg2> ...
#[tokio::main]
async fn main() -> Result<()> {
    let (image_name, image_tag, command, command_args) =
        parse_args().with_context(|| "Parsing args failed")?;

    let accept_header_manifest_v2 = "application/vnd.docker.distribution.manifest.v2+json";

    let registry_client =
        RegistryClient::build_for_image(&image_name, &image_tag, accept_header_manifest_v2)
            .await
            .with_context(|| "Building registry API client failed")?;

    let manifest = registry_client.download_default_manifest().await?;

    let layer_digests: Vec<String> = registry_client.download_layer_digests(manifest).await?;

    let sandbox = Sandbox::new("mydocker_root").with_context(|| "Initial root directory setup")?;

    registry_client
        .pull_image_layers(&sandbox.root_path, layer_digests)
        .await
        .err_cleanup(&sandbox.root_path)?;

    sandbox
        .run(&command, &command_args)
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
