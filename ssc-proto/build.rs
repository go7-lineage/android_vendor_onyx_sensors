fn main() {
    protobuf_codegen::Codegen::new()
        .pure()
        .cargo_out_dir("proto")
        .include("proto")
        .input("proto/sns.proto")
        .run_from_script();
}
