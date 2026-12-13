//! Compile the cluster protobuf with `protox` (pure Rust), so builds need
//! no system `protoc`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = "../../proto";
    let file = "../../proto/kairox/cluster/v1/cluster.proto";
    println!("cargo:rerun-if-changed={file}");
    let fds = protox::compile([file], [root])?;
    tonic_prost_build::configure().build_client(true).build_server(true).compile_fds(fds)?;
    Ok(())
}
