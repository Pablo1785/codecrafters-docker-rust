use anyhow::{Context, Result, anyhow};

// Usage: your_docker.sh run <image> <command> <arg1> <arg2> ...
fn main() -> Result<()> {
    // You can use print statements as follows for debugging, they'll be visible when running tests.
    println!("Logs from your program will appear here!");

    let args: Vec<_> = std::env::args().collect();
    let Some(command) = &args.get(3) else {
        return Err(anyhow!("Too few arguments. 3rd argument should be the command to run. Got: {:?}", args));
    };
    let Some(command_args) = args.get(4..) else {
        return Err(anyhow!("Too few arguments. 4th and more arguments should be the arguments to the command. Got: {:?}", args));
    };
    let output = std::process::Command::new(command)
        .args(command_args)
        .output()
        .with_context(|| {
            format!(
                "Tried to run '{}' with arguments {:?}",
                command, command_args
            )
        })?;
    
    if output.status.success() {
        let std_out = std::str::from_utf8(&output.stdout)?;
        println!("{}", std_out);
    } else {
        std::process::exit(1);
    }

    Ok(())
}
