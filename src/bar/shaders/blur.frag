// u[2]: step in fractions, sigma in pixels. Two neighbours with one sample
void main() {
    vec2 at = p / u[1].xy, d = u[2].xy;
    float s = u[2].z, k = -0.5 / (s * s);
    vec4 sum = texture(a, at);
    float n = 1.0;
    int r = int(ceil(s * 3.0));
    for (int i = 1; i <= r; i += 2) {
        float x = float(i), w1 = exp(k * x * x), w2 = exp(k * (x + 1.0) * (x + 1.0)), w = w1 + w2;
        vec2 e = d * (x + w2 / w);
        sum += (texture(a, at + e) + texture(a, at - e)) * w;
        n += 2.0 * w;
    }
    o = sum / n;
}
