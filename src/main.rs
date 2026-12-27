fn main() -> std::process::ExitCode {
    godl::cmd::main()
}

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOC: godl::alloc::Recycler = godl::alloc::Recycler::new();
