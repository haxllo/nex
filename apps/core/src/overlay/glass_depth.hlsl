// Launcher-only opt-in lens. Glass Studio (#739) compared three authored
// optical profiles on synthetic scenes. Regular-sized launcher panels use
// Depth; compact height shifts toward Rolled. Same HWND/client/16 DIP shape.
// This entry deliberately has no external shadow, swatches, debug or tint
// branching. Its backdrop comes from the existing consented GPU-only crop.

struct DepthLook
{
    float width;
    float tilt;
    float thickness;
    float diffusion;
    float ambient;
    float bounce;
    float sheenWidth;
    float darkWidth;
};

// Nothing snaps at a view boundary: the same response works through compact,
// short results and full launcher heights, in device-independent units.
DepthLook DepthProfile(float shortSide)
{
    float pane = smoothstep(78.0, 210.0, shortSide);
    DepthLook l;
    l.width = clamp(shortSide * lerp(0.30, 0.25, pane), 12.0, lerp(68.0, 62.0, pane));
    l.tilt = lerp(2.80, 3.30, pane);
    l.thickness = lerp(0.58, 0.60, pane);
    l.diffusion = lerp(1.90, 2.05, pane);
    l.ambient = lerp(0.10, 0.17, pane);
    l.bounce = lerp(0.08, 0.14, pane);
    l.sheenWidth = lerp(1.8, 2.8, pane);
    l.darkWidth = lerp(4.5, 7.0, pane);
    return l;
}

// Signed-distance coverage always uses the real 16 DIP contour. The optical
// normal is smoother: blend the normal of a longer radius across the corner
// and round the inside diagonal hand-off as well. No abrupt normal flip in
// the part of the shoulder that still contributes appreciable displacement.
float2 DepthNormal(float2 p, float2 h, float radius, float width)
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
float DepthRoll(float depth, DepthLook l)
{
    float t = saturate(depth / l.width);
    float a = (1.0 - t);
    float weight = a * a * a * (1.0 + 3.0 * t + 6.0 * t * t);
    float angle = atan(l.tilt * weight);
    return l.width * l.thickness * tan(angle - asin(sin(angle) / IOR));
}

float DepthGaussian(float x) { return exp(-0.5 * x * x); }

float3 DepthSample(float2 at, float level)
{
    return tA.SampleLevel(sLin, at / uWin.zw, level).rgb;
}

// Local low-frequency environment, not a fake diagonal white border.
// Tangential taps make a reflected highlight move around the shape rather
// than reproducing the underlying bright object as a second image.
float3 DepthLighting(float3 body, float2 original, float2 normal, float d, float s, DepthLook l)
{
    if (d > l.width) return body;
    float2 tangent = float2(-normal.y, normal.x);
    float2 edge = original + normal * d * s;
    float2 outside = edge + normal * (4.5 + 0.22 * l.width) * s;
    float tangentReach = clamp(0.25 * l.width, 4.0, 14.0) * s;
    // Blur the light probes over the same neighborhood in DIP at every DPI.
    float scaleMip = log2(s);
    float3 a = DepthSample(outside - tangentReach * tangent, 3.5 + scaleMip);
    float3 b = DepthSample(outside, 3.5 + scaleMip);
    float3 c = DepthSample(outside + tangentReach * tangent, 3.5 + scaleMip);
    float3 env = (a + 2.0 * b + c) * 0.25;
    float3 nearby = DepthSample(edge - normal * (0.34 * l.width + 2.0) * s, 3.75 + scaleMip);
    float outerL = dot(env, LUMA_W);
    float nearL = dot(nearby, LUMA_W);
    // Low-contrast highlights deserve a response, not a black/off cliff.
    // The soft source taps still suppress individual pixels and sharp edges.
    float dark = 1.0 - smoothstep(0.08, 0.50, max(outerL, nearL));
    // Recover actual dim-scene gradient contrast without turning up the
    // fixed key or the maximum lobe strength. Zero contrast still emits no glint.
    float gradient = (outerL - nearL) * lerp(1.0, 1.95, dark);
    float rising = smoothstep(0.017, 0.34, gradient);
    float falling = smoothstep(0.025, 0.44, nearL - outerL);

    // A fixed, neutral grazing key gives a black pane gentle curvature.
    // It is a broad one-sided roll, not a line around the window, and
    // dims as scene light takes over. A black scene has no moving glint.
    float ndl = max(0.0, dot(normal, float2(-0.61, -0.79)));
    float key = lerp(0.006, 0.058, dark) * ndl * ndl;
    float local = rising * (0.64 * l.ambient * (0.62 + 0.38 * outerL) + 0.70 * l.bounce);
    // One roll through the rim, not a bright lip followed by a separate
    // bright band. Slightly broaden the grazing lobe at round corners.
    float arc = 2.0 * abs(normal.x * normal.y);
    float sheen = (0.9 * l.sheenWidth + 0.6) * (1.0 + 0.18 * arc);
    float roll = DepthGaussian((d - 2.2) / sheen);
    float strength = key + local;
    float tintFromScene = 0.28 * local / max(0.0001, strength);
    float3 lightColor = lerp(float3(1.0, 1.0, 1.0), env, tintFromScene);
    body = lerp(body, lightColor, roll * strength);
    // Dry down gradually from the contour. Don't draw another dark line
    // inside the highlight or let a luma threshold trace the corner.
    float inner = DepthGaussian(d / l.darkWidth);
    body *= 1.0 - (0.013 + 0.040 * falling) * inner;
    return body;
}

struct DepthRay
{
    float depth;
    float2 normal;
    float2 shift;
    DepthLook look;
};

DepthRay DepthTrace(float2 at)
{
    float2 p = (at - uWin.xy * 0.5 - uSub.xy) / uShape.w;
    float2 h = uShape.xy;
    float r = min(uShape.z, min(h.x, h.y));
    float2 unused;
    DepthRay ray;
    ray.depth = -ShapeDist(p, h, r, unused);
    ray.look = DepthProfile(2.0 * min(h.x, h.y));
    ray.normal = 0.0;
    ray.shift = 0.0;
    // The large center is identity. Skip normal/trigonometry there.
    [branch] if (ray.depth < ray.look.width)
    {
        ray.normal = DepthNormal(p, h, r, ray.look.width);
        ray.shift = -ray.normal * DepthRoll(max(0.0, ray.depth), ray.look);
    }
    return ray;
}

// This monotonically compressed shoulder matches the contrast endpoints
// of ReadableBody, but its slope is also continuous as the scene crosses
// the limit. A hard slope change inside a smooth gradient reads as a band.
float3 DepthReadableBody(float3 rgb, float ink)
{
    float3 lin = LinearRgb(rgb);
    float before = dot(lin, LUMA_W);
    if (ink > 1.5 && before < 0.42)
    {
        float delta = 0.42 - before;
        float target = 0.42 - (0.315 * delta) / (0.315 + delta);
        return EncodedRgb(lerp(lin, 1.0, (target - before) / (1.0 - before)));
    }
    if (ink < 1.5 && before > 0.07)
    {
        float delta = before - 0.07;
        float target = 0.07 + (0.05845714 * delta) / (0.05845714 + delta);
        return EncodedRgb(lin * (target / before));
    }
    return rgb;
}

// Protect the one held ink on the same optical plane. Fading the full
// correction from zero over 4–10.5 DIP made a visible bright band on dark
// scenes, even though the refracted source coordinates were continuous.
// A conservative small relaxation at the very edge leaves some separation
// without making a different backdrop start a few pixels into the pane.
float3 DepthReadableSheet(float3 body, float ink, float d)
{
    if (ink <= 0.5) return body;
    float weight = lerp(0.85, 1.0, smoothstep(0.0, 15.0, d));
    return lerp(body, DepthReadableBody(body, ink), weight);
}

float4 PSLauncherDepth(float4 pos : SV_Position) : SV_Target
{
    float s = uShape.w;
    DepthRay ray = DepthTrace(pos.xy);
    float coverage = saturate(ray.depth * s + 0.5);
    float2 original = pos.xy + uExt.z;
    float2 redirect = original + ray.shift * s;
    // Derivatives must be evaluated before divergent coverage branches.
    float2 dx = ddx_fine(redirect);
    float2 dy = ddy_fine(redirect);
    if (coverage <= 0.0) return 0.0;
    SoftFootprint footprint = BalancedFootprint(dx, dy, ray.look.diffusion * s);
    float3 rgb = TapBalanced(redirect, footprint);
    float d = max(0.0, ray.depth);
    rgb = DepthReadableSheet(rgb, uOpt.z, d);
    // Place the grazing light on top of the readable optical sheet. It
    // no longer disappears when the scene tone meets the ink limiter.
    rgb = DepthLighting(rgb, original, ray.normal, d, s, ray.look);
    return float4(rgb * coverage, coverage);
}

// Compiled separately and embedded in tests only. It never samples the
// backdrop. WARP measures the production tracer's signed mapping, not
// a CPU approximation, to catch folds in compact/mid/full geometry.
float4 PSLauncherDepthMap(float4 pos : SV_Position) : SV_Target
{
    float2 shift = DepthTrace(pos.xy).shift;
    uint2 packed = (uint2)round(saturate(0.5 + shift / 256.0) * 65535);
    return float4(packed.x >> 8, packed.x & 255, packed.y >> 8, packed.y & 255) / 255.0;
}
