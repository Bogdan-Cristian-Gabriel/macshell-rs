// A picture made smaller or larger, every pixel the average of what it covers. u[2]: the picture's own rectangle in pixels
// (u[0] is a bit larger when that lies between pixels); u[3]: brightness, strength of the tint; u[4]: tint; u[5]: part of the source in fractions
void main() {
    vec2 size = vec2(textureSize(a, 0)), from = u[5].xy * size, part = u[5].zw * size, k = part / u[2].zw;
    vec2 c = p - u[2].xy;
    vec2 cov2 = clamp(min(c + 0.5, u[2].zw - c + 0.5), 0.0, 1.0);
    float cov = cov2.x * cov2.y;
    if (cov <= 0.0) discard;
    vec2 lo = from + clamp((c - 0.5) * k, vec2(0.0), part), hi = from + clamp((c + 0.5) * k, vec2(0.0), part);
    vec4 s = vec4(0.0);
    float n = 0.0;
    // more than twelve in a row are sampled in steps
    ivec2 i0 = ivec2(floor(lo)), i1 = ivec2(ceil(hi)), st = max((i1 - i0 + 11) / 12, ivec2(1));
    for (int y = i0.y; y < i1.y; y += st.y) for (int x = i0.x; x < i1.x; x += st.x) {
        vec2 t = vec2(x, y), w = max(min(hi, t + vec2(st)) - max(lo, t), 0.0);
        vec4 q = texelFetch(a, clamp(ivec2(x, y) + st / 2, ivec2(0), ivec2(size) - 1), 0);
        s += q * w.x * w.y;
        n += w.x * w.y;
    }
    s /= max(n, 1e-6);
    // the source has no transparency
    if (u[4].w > 0.0) s.a = 1.0;
    float b = u[3].x, t = u[3].y;
    if (b != 0.0 || t != 0.0) {
        vec3 v = (s.rgb - 0.5 * s.a) * (1.0 + 0.04 * t) + 0.5 * s.a + b * s.a;
        float g = dot(v, vec3(0.299, 0.587, 0.114));
        s.rgb = clamp(g + (v + (g * u[4].rgb - v) * t - g) * (1.0 - 0.75 * t), vec3(0.0), vec3(s.a));
    }
    o = s * cov * u[1].z;
}
