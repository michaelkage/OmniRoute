use omni_inference::{BackendKind, CpuBackend, ExecutionBackend};

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("backend") => {
            let backend = CpuBackend;
            let capabilities = backend.capabilities();
            println!("backend={:?} i4={} streaming={}", BackendKind::Cpu,
                capabilities.supports_i4, capabilities.supports_streaming);
        }
        Some("version") | None => println!("OmniRoute local runtime {}", env!("CARGO_PKG_VERSION")),
        Some(command) => {
            eprintln!("unknown command: {command}");
            eprintln!("usage: omni-local [version|backend]");
            std::process::exit(2);
        }
    }
}
