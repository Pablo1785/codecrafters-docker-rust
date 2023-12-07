use std::{ffi::CString, path::PathBuf};

use anyhow::{anyhow, Context, Result};
use libc::c_void;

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

    let mut child_exit_status = 0;
    let child_exit_status_ptr = &mut child_exit_status as *mut _; 
    unsafe {
        let child_stack_size = 1024 * 1024;
        let child_stack = libc::malloc(child_stack_size);
        let mut arg = ChildCommandArgs {
            command,
            command_args,
            child_root_dir_path,
        };
        let arg_ptr = &mut arg as *mut _ as *mut libc::c_void;
        let child_pid = libc::clone(
            run,
            child_stack.add(child_stack_size),
            libc::CLONE_NEWPID | libc::CLONE_IO | libc::CLONE_FS | libc::SIGCHLD,
            arg_ptr,
        );
        libc::waitpid(child_pid, child_exit_status_ptr, libc::WEXITED);
    }
    if child_exit_status_ptr.is_null() {
        println!("NULL exit status!");
    }

    if let Some(&child_exit_code) = unsafe { child_exit_status_ptr.as_ref() } {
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

#[repr(C)]
struct ChildCommandArgs<'a> {
    command: &'a str,
    command_args: &'a [String],
    child_root_dir_path: &'a str,
}

#[no_mangle]
extern "C" fn run(arg: *mut c_void) -> i32 {
    let Some(&ChildCommandArgs {
        command,
        command_args,
        child_root_dir_path,
    }) = (unsafe {
        let arg_struct: *mut ChildCommandArgs = arg.cast();
        arg_struct.as_ref()
    })
    else {
        return -1;
    };
    let chroot_path = CString::new(child_root_dir_path).unwrap();
    let chroot_success_code =
        unsafe { libc::chroot(chroot_path.as_ptr()) };
    if chroot_success_code != 0 {
        let _os_err = std::io::Error::last_os_error();
        return -1;
    }
    std::env::set_current_dir(child_root_dir_path).unwrap();
    match run_command_as_child(command, command_args) {
        Ok(output) => output.status.code().unwrap_or(-1),
        Err(_) => -1,
    }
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
