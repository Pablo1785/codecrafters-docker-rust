use std::{
    ffi::CString,
    path::{Path, PathBuf},
};

use anyhow::{anyhow, Context, Result};

// Usage: your_docker.sh run <image> <command> <arg1> <arg2> ...
fn main() -> Result<()> {
    let (command, command_args) = parse_args().with_context(|| "Parsing args failed")?;

    let child_root_dir_path = PathBuf::from("mydocker_root");
    run_sandbox(&child_root_dir_path, &command, &command_args).cleanup(child_root_dir_path)
}

fn run_sandbox(root_path: impl AsRef<Path>, command: &str, command_args: &[String]) -> Result<()> {
    let root_path = root_path.as_ref();
    create_root(&root_path).with_context(|| "Initial root directory setup")?;

    copy_binary(&root_path, &command)?;

    sandbox_files(&root_path)?;

    sandbox_processes()?;

    if let Some(child_exit_code) = run_command(&command, &command_args)?
        .status
        .code()
    {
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

fn parse_args<'a>() -> Result<(String, Vec<String>)> {
    let mut args = std::env::args().skip(3);
    let Some(command) = args.nth(0) else {
        return Err(anyhow!(
            "Too few arguments. 3rd argument should be the command to run. Got: {:?}",
            std::env::args()
        ));
    };
    let command_args: Vec<String> = args.collect();
    if command_args.len() < 1 {
        return Err(anyhow!("Too few arguments. 4th and more arguments should be the arguments to the command. Got: {:?}", std::env::args()));
    };

    Ok((command, command_args))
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
