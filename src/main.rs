use std::path::Path;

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
    cleanup(create_root(child_root_dir_path).with_context(|| "Initial root directory setup"), child_root_dir_path)?;

    // TODO: Copy the executed binary

    unsafe {
        libc::chroot(child_root_dir_path.as_ptr().cast());
    }

    let output = cleanup(run_command_as_child(command, command_args), child_root_dir_path)?;

    if let Some(child_exit_code) = output.status.code() {
        std::process::exit(child_exit_code);
    }

    cleanup(Ok(()), child_root_dir_path)
}


fn create_root(child_root_dir_path: &str) -> Result<()> {
    std::fs::create_dir(child_root_dir_path).with_context(|| "Creating root directory for mydocker")?;

    // Create /dev/null
    std::fs::create_dir(format!("{child_root_dir_path}/dev"))
        .with_context(|| "Creating dev directory in the root directory of mydocker")?;
    std::fs::File::create(format!("{child_root_dir_path}/dev/null"))
        .with_context(|| "Creating null file in /dev/ of root directory of mydocker")?;
    Ok(())
}

fn run_command_as_child(command: &str, command_args: &[String]) -> Result<std::process::Output> {
    let output = std::process::Command::new(command)
        .args(command_args)
        .output()
        .with_context(|| {
            format!(
                "Tried to run '{}' with arguments {:?}",
                command, command_args
            )
        })?;
    let std_out = std::str::from_utf8(&output.stdout)?;
    print!("{}", std_out);
    let std_err = std::str::from_utf8(&output.stderr)?;
    eprint!("{}", std_err);
    Ok(output)
}

fn cleanup<T>(res: Result<T>, child_root_dir_path: &str) -> Result<T> {
    if let Err(err) = res {
        if let Err(_) = std::fs::remove_dir_all(child_root_dir_path) {
            return Err(err).with_context(|| "Removing mydocker root");
        } else {
            return Err(err);
        }
    } else {
        std::fs::remove_dir_all(child_root_dir_path).with_context(|| "Removing mydocker root")?;
        res
    }
}