use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=src/proto_src");

    let proto_dir = PathBuf::from("src/proto_src");
    let protos = [
        "device_to_device_messages.proto",
        "offline_wire_formats.proto",
        "securegcm.proto",
        "securemessage.proto",
        "ukey.proto",
        "wire_format.proto",
    ]
    .map(|name| proto_dir.join(name));

    for proto in &protos {
        println!("cargo:rerun-if-changed={}", proto.display());
    }

    let protoc = protoc_bin_vendored::protoc_bin_path().expect("vendored protoc is unavailable");
    std::env::set_var("PROTOC", protoc);

    prost_build::compile_protos(&protos, &[&proto_dir])
        .expect("failed to compile Quick Share protobuf definitions");
}
