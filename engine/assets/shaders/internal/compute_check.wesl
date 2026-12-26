@shader(domain(compute), hidden)
@group(0) @binding(0) var<storage, read_write> output: array<u32, 1>;

@pass(role(compute_check), name(compute))
@compute @workgroup_size(1)
fn compute_main() {
    output[0] = 0x12345678u;
}
