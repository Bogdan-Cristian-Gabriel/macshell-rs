// u[2]: part of the picture, in fractions; u[3].x > 0: without transparency
void main() {
    vec2 q = (p - u[0].xy) / u[0].zw;
    vec4 c = texture(a, u[2].xy + q * u[2].zw);
    if (u[3].x > 0.0) c.a = 1.0;
    o = c * u[1].z;
}
