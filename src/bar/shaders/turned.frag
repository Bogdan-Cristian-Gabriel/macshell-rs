// A picture turned around its middle. u[2]: middle in pixels, its size; u[3]: cosine and sine
void main() {
    vec2 d = p - u[2].xy, q = vec2(d.x * u[3].x + d.y * u[3].y, d.y * u[3].x - d.x * u[3].y), h = vec2(u[2].z * 0.5);
    vec2 c = clamp(h - abs(q) + 0.5, 0.0, 1.0);
    if (c.x * c.y <= 0.0) discard;
    // four samples: it is usually a bit smaller than the picture
    vec4 s = vec4(0.0);
    for (int i = 0; i < 4; i++) s += texture(a, (q + (vec2(i & 1, i >> 1) - 0.5) * 0.5 + h) / u[2].z);
    o = s * 0.25 * c.x * c.y * u[1].z;
}
