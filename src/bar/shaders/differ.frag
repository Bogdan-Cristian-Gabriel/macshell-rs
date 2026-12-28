// Leaves nothing where two pictures are the same. u[2]: the part that matters. Every pixel of it is looked at
void main() {
    vec2 size = vec2(textureSize(a, 0)), k = u[2].zw * size / u[1].xy;
    ivec2 lo = ivec2(floor(u[2].xy * size + (p - 0.5) * k)), hi = ivec2(ceil(u[2].xy * size + (p + 0.5) * k)), end = ivec2(size) - 1;
    for (int y = lo.y; y < hi.y; y++) for (int x = lo.x; x < hi.x; x++) {
        ivec2 q = clamp(ivec2(x, y), ivec2(0), end);
        if (texelFetch(a, q, 0) != texelFetch(b, q, 0)) { o = vec4(1.0); return; }
    }
    discard;
}
