use std::{ffi::CString, path::PathBuf};

use anyhow::{anyhow, Context, Result};

// Usage: your_docker.sh run <image> <command> <arg1> <arg2> ...
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    let Some(command) = &args.get(3) else {
        return Err(anyhow!(
            "Too few arguments. 3rd argument should be the command to run. Got: {:?}",
            args
        ));
    };
    let Some(command_args) = args.get(4..) else {
        return Err(anyhow!("Too few arguments. 4th and more arguments should be the arguments to the command. Got: {:?}", args));
    };

    let child_root_dir_path = "mydocker_root";
    create_root(child_root_dir_path).with_context(|| "Initial root directory setup")?;

    // TODO: Copy the executed binary
    copy_binary(child_root_dir_path, &command)?;

    let chroot_path = CString::new(child_root_dir_path)?;
    let chroot_success_code =
        unsafe { libc::chroot(chroot_path.as_ptr()) };
    if chroot_success_code != 0 {
        let os_err = std::io::Error::last_os_error();
        return Err(anyhow!("chroot failed, last OS error: {}", os_err));
    }

    #[cfg(target_os = "linux")]
    unsafe {
        libc::unshare(libc::CLONE_NEWPID);
    }
    if let Some(child_exit_code) = run_command_as_child(command, command_args)?.status.code() {
        std::process::exit(child_exit_code);
    }
    Ok(())
}

fn create_root(child_root_dir_path: &str) -> Result<()> {
    let p = std::path::PathBuf::from(child_root_dir_path);
    if !p.exists() {
        std::fs::create_dir(child_root_dir_path)
            .with_context(|| "Creating root directory for mydocker")?;
    }
    let dev = p.join("dev");

    // Create /dev/null
    if !dev.exists() {
        std::fs::create_dir(format!("{child_root_dir_path}/dev"))
            .with_context(|| "Creating dev directory in the root directory of mydocker")?;
    }

    let null = dev.join("null");
    if !null.exists() {
        std::fs::File::create(format!("{child_root_dir_path}/dev/null"))
            .with_context(|| "Creating null file in /dev/ of root directory of mydocker")?;
    }
    Ok(())
}

fn run_command_as_child(command: &str, command_args: &[String]) -> Result<std::process::Output> {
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

fn cleanup(child_root_dir_path: &str) -> Result<()> {
    std::fs::remove_dir_all(child_root_dir_path).with_context(|| "Removing mydocker root")
}

fn copy_binary(child_root_dir_path: &str, command: &str) -> Result<()> {
    let root_p = PathBuf::from(child_root_dir_path);
    let bin_target = root_p.join(
        command
            .strip_prefix("/")
            .ok_or_else(|| anyhow!("Binary must start with '/'. Binary path: {}", command))?,
    );
    let p = PathBuf::from(&bin_target);
    std::fs::create_dir_all(
        p.parent()
            .ok_or_else(|| anyhow!("No parent dir for target: {}", bin_target.display()))?,
    )?;
    match std::fs::copy(command, p).with_context(|| {
        format!(
            "Copying binary to mydocker root. Target: {}",
            bin_target.display()
        )
    }) {
        Ok(_) => Ok(()),
        Err(err) => {
            cleanup(child_root_dir_path)?;
            return Err(err);
        }
    }
}
