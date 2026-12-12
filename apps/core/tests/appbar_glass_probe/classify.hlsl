// Source is only the 8x3 grid of sample points copied by the test.
// Never write colour data to the CPU-readable result.
Texture2D<float4> samples : register(t0);
RWTexture2D<uint> verdict : register(u0);

bool matchesRow(uint row, uint seed) {
    [unroll] for (uint i = 0; i < 8; ++i) {
        uint code = (i + 2 * row + seed) % 8;
        float3 expected = float3((code & 1) ? 184 : 72,
                                 (code & 2) ? 184 : 72,
                                 (code & 4) ? 184 : 72);
        if (any(abs(samples.Load(int3(i, row, 0)).rgb * 255 - expected) > 15))
            return false;
    }
    return true;
}

uint classify(uint row, uint phase) {
    if (matchesRow(row, 4)) return 1;     // foreground
    if (matchesRow(row, phase)) return 2; // correct moving background
    [unroll] for (uint i = 0; i < 8; ++i)
        if (any(samples.Load(int3(i, row, 0)).rgb > 0.04)) return 4;
    return 3;                              // black, not an excluded window pass
}

[numthreads(1, 1, 1)]
void main() {
    uint result = 0;
    [unroll] for (uint phase = 0; phase < 4; ++phase) {
        if (matchesRow(2, phase))
            result = ((phase + 1) << 8) | (classify(0, phase) << 4) | classify(1, phase);
    }
    verdict[uint2(0, 0)] = result;
}
