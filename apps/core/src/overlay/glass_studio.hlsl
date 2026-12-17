// Synthetic Glass Studio. build.rs compiles this entry with glass_ps.hlsl
// for shared backdrop filtering, but only the WARP fixtures embed the pass.
// No live material opts into it. In this entry uLensA packs the profile,
// shadow flag, illumination gain, and coordinate-debug flag respectively.

struct StudioLook
{
    float width;
    float tilt;
    float thickness;
    float diffusion;
    float ambient;
    float bounce;
    float sheenWidth;
    float darkWidth;
    float gravity;
};

StudioLook StudioProfile(float profile, float shortSide)
{
    StudioLook l;
    if (profile < 1.5)      // ROLLED: distinguish material by distortion, not the edge line
    {
        l.width = clamp(shortSide * 0.30, 12.0, 68.0);
        l.tilt = 2.80; l.thickness = 0.58; l.diffusion = 1.90;
        l.ambient = 0.09; l.bounce = 0.07; l.sheenWidth = 1.8;
        l.darkWidth = 4.5; l.gravity = 0.0;
    }
    else if (profile < 2.5) // LIGHTFIELD: thinner profile, light follows the local scene
    {
        l.width = clamp(shortSide * 0.16, 9.0, 42.0);
        l.tilt = 2.20; l.thickness = 0.45; l.diffusion = 2.15;
        l.ambient = 0.20; l.bounce = 0.18; l.sheenWidth = 2.2;
        l.darkWidth = 5.0; l.gravity = 0.0;
    }
    else                   // DEPTH: full pane with quiet center and an external contact falloff
    {
        l.width = clamp(shortSide * 0.25, 12.0, 62.0);
        l.tilt = 3.30; l.thickness = 0.60; l.diffusion = 2.05;
        l.ambient = 0.15; l.bounce = 0.13; l.sheenWidth = 2.8;
        l.darkWidth = 7.0; l.gravity = 1.0;
    }
    return l;
}

// Signed-distance coverage always uses the real 16 DIP contour. The optical
// normal is smoother: blend the normal of a longer radius across the corner
// and round the inside diagonal hand-off as well. No abrupt normal flip in
// the part of the shoulder that still contributes appreciable displacement.
float2 StudioNormal(float2 p, float2 h, float radius, float width)
{
    float turn = min(max(radius, 0.63 * width), min(h.x, h.y));
    float2 q = abs(p) - (h - turn);
    float softness = max(4.0, width * 0.52);
    // Smooth positive part. It stays differentiable through both
    // corner axes, unlike nearest-edge picking at the inside diagonal.
    float2 n = (q + sqrt(q * q + softness * softness))
        * clamp(p / max(4.0, width * 0.8), -1.0, 1.0);
    return n / max(0.0001, length(n));
}

// Smoothstep's quintic complement integrated as a local slope profile. Both
// first and second derivatives flatten into the undistorted body. Unlike the
// old steep squircle derivative, the outer incline is finite. The per-profile
// thickness budget is tested against reversal and folds on the actual map.
float StudioRoll(float depth, StudioLook l)
{
    float t = saturate(depth / l.width);
    float a = (1.0 - t);
    float weight = a * a * a * (1.0 + 3.0 * t + 6.0 * t * t);
    float angle = atan(l.tilt * weight);
    return l.width * l.thickness * tan(angle - asin(sin(angle) / IOR));
}

float StudioGaussian(float x) { return exp(-0.5 * x * x); }

float3 StudioSample(float2 at, float level)
{
    return tA.SampleLevel(sLin, at / uWin.zw, level).rgb;
}

// Local low-frequency environment, not a fake diagonal white border.
// Tangential taps make a reflected highlight move around the shape rather
// than reproducing the underlying bright object as a second image.
float3 StudioLighting(float3 body, float2 original, float2 normal, float d, float s, StudioLook l)
{
    if (d > l.width || uLensA.z <= 0.0) return body;
    float2 tangent = float2(-normal.y, normal.x);
    float2 edge = original + normal * d * s;
    float2 outside = edge + normal * (4.5 + 0.22 * l.width) * s;
    float tangentReach = clamp(0.25 * l.width, 4.0, 14.0) * s;
    float3 a = StudioSample(outside - tangentReach * tangent, 3.5);
    float3 b = StudioSample(outside, 3.5);
    float3 c = StudioSample(outside + tangentReach * tangent, 3.5);
    float3 env = (a + 2.0 * b + c) * 0.25;
    float3 nearby = StudioSample(edge - normal * (0.34 * l.width + 2.0) * s, 3.75);
    float outerL = dot(env, LUMA_W);
    float nearL = dot(nearby, LUMA_W);
    float rising = smoothstep(0.025, 0.40, outerL - nearL);
    float falling = smoothstep(0.025, 0.44, nearL - outerL);
    // Deliberately leave a subtle key on flat scenes so a black pane still
    // has form. It is much quieter than a painted opaque stroke.
    float key = 0.018 * pow(max(0.0, dot(normal, float2(-0.61, -0.79))), 2.0);
    float light = l.ambient * rising * (0.60 + 0.40 * outerL);
    float lip = StudioGaussian((d - 0.7) / (l.sheenWidth * 0.70));
    float bloom = StudioGaussian((d - 1.8) / (l.sheenWidth * 2.10));
    float3 softWhite = lerp(float3(0.93, 0.93, 0.93), env, 0.28);
    // A neutral thin lip and a larger softer color bounce are separate.
    // The color appears only where the material has a local lamp to reflect.
    body = lerp(body, float3(1.0, 1.0, 1.0), (key + light * 0.72) * lip * uLensA.z);
    body = lerp(body, softWhite, (0.24 * key + l.bounce * rising) * bloom * uLensA.z);
    float inner = StudioGaussian((d - 0.72 * l.darkWidth) / l.darkWidth);
    body *= 1.0 - (0.015 + 0.062 * falling) * inner * uLensA.z;
    return body;
}

float StudioContactShadow(float2 p, float2 h, float r, float coverage, StudioLook l)
{
    if (coverage >= 1.0 || l.gravity == 0.0 || uLensA.y < 0.5) return 0.0;
    float2 unused;
    float d = max(0.0, ShapeDist(p - float2(0.0, 3.5), h, r, unused));
    float far = max(0.0, ShapeDist(p - float2(0.0, 8.0), h, r, unused));
    float warm = (0.15 * StudioGaussian(d / 4.6) + 0.057 * StudioGaussian(far / 11.0));
    warm *= 1.0 - smoothstep(24.0, 36.0, d);
    return warm * (1.0 - coverage);
}

float4 PSGlassStudio(float4 pos : SV_Position) : SV_Target
{
    float s = uShape.w;
    float2 p = (pos.xy - uWin.xy * 0.5 - uSub.xy) / s;
    float2 h = uShape.xy;
    float r = min(uShape.z, min(h.x, h.y));
    float2 ns;
    float depth = -ShapeDist(p, h, r, ns);
    float cov = saturate(depth * s + 0.5);
    StudioLook l = StudioProfile(uLensA.x, 2.0 * min(h.x, h.y));
    float2 normal = StudioNormal(p, h, r, l.width);

    // No central magnification and no hue split, grade or fixed tint. The
    // redirected image is what separates the pane from the background.
    float2 original = pos.xy + uExt.z;
    float2 shift = -normal * StudioRoll(max(0.0, depth), l);
    float2 redirect = original + shift * s;
    float2 dx = ddx_fine(redirect);
    float2 dy = ddy_fine(redirect);
    if (uLensA.w > 0.5)
    {
        // Pack the signed two-DIP-coordinate displacement with a
        // 1/256 DIP step; never the original, image, or derived scene data.
        uint2 packed = (uint2)round(saturate(0.5 + shift / 256.0) * 65535);
        return float4(packed.x >> 8, packed.x & 255, packed.y >> 8, packed.y & 255) / 255.0;
    }
    float a = cov + StudioContactShadow(p, h, r, cov, l);
    float3 rgb = 0.0;
    if (cov > 0.0)
    {
        SoftFootprint f = BalancedFootprint(dx, dy, l.diffusion * s);
        rgb = TapBalanced(redirect, f);
        rgb = StudioLighting(rgb, original, normal, max(0.0, depth), s, l);
        if (uOpt.z > 0.5)
            rgb = lerp(rgb, ReadableBody(rgb, uOpt.z), smoothstep(4.0, 10.5, depth));
    }
    return float4(rgb * cov, a);
}
