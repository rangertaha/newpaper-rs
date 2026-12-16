//! newspaperd: the news server, also run as `rnews server`.

fn main() {
    newspaper::server::main_from(std::env::args_os());
}
