use anyhow::{anyhow, Context, Result};
use std::{
    ffi::CString,
    path::{Path, PathBuf},
};

pub struct Sandbox {
    pub root_path: PathBuf,
}

impl Sandbox {
    pub fn new(root_path: impl AsRef<Path>) -> Result<Self> {
        let root_path = root_path.as_ref();
        let dev = root_path.join("dev");

        // Create /dev/null
        let dir_res = std::fs::create_dir_all(&dev)
            .with_context(|| format!("Creating directories on path {:#?} failed", dev));

        let null = dev.join("null");
        let null_res = std::fs::File::create(null)
            .with_context(|| "Creating null file in /dev/ of root directory of mydocker");

        dir_res.and(null_res).err_cleanup(root_path)?;
        Ok(Self {
            root_path: root_path.to_owned(),
        })
    }

    fn sandbox_files(&self) -> Result<()> {
        let chroot_path =
            CString::new(self.root_path.to_str().expect(
                "Programmer error - child process root directory path must be valid UTF-8",
            ))?;
        let old_path = CString::new(
            self.root_path
                .parent()
                .expect("Root path must not be the current system root")
                .to_str()
                .expect("Root directory path must be valid UTF-8"),
        )?;
        let chroot_success_code = unsafe {
            libc::syscall(
                libc::SYS_pivot_root,
                chroot_path.as_ptr(),
                old_path.as_ptr(),
            );
            libc::chdir(chroot_path.as_ptr())
        };
        if chroot_success_code != 0 {
            let os_err = std::io::Error::last_os_error();
            return Err(anyhow!("pivot_root failed, last OS error: {}", os_err));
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

    fn copy_binary(&self, command: &str) -> Result<()> {
        let bin_target = self.root_path.join(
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

    pub fn run(&self, command: &str, command_args: &[String]) -> Result<()> {
        let copy_res = self.copy_binary(&command);

        let file_res = self.sandbox_files();

        let process_res = Self::sandbox_processes();

        let command_res = Self::run_command(&command, &command_args);

        let command_output = copy_res
            .and(file_res)
            .and(process_res)
            .and(command_res)
            .cleanup(&self.root_path)?;

        if let Some(child_exit_code) = command_output.status.code() {
            std::process::exit(child_exit_code)
        }
        Ok(())
    }
}

pub trait Cleanup<T> {
    fn err_cleanup(self, root_path: impl AsRef<Path>) -> Result<T>;
    fn cleanup(self, root_path: impl AsRef<Path>) -> Result<T>;
}

impl<T> Cleanup<T> for Result<T> {
    fn err_cleanup(self, root_path: impl AsRef<Path>) -> Result<T> {
        if self.is_err() {
            self.cleanup(root_path)
        } else {
            self
        }
    }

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
