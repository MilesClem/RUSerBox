#version 450

layout(set = 0, binding = 0) uniform sampler2D u_tex;

layout(push_constant) uniform Parameters {
    vec2 screen_points;
    uint srgb_target;
    uint pad;
};

layout(location = 0) in vec2 v_uv;
layout(location = 1) in vec4 v_srgba;

layout(location = 0) out vec4 out_color;

vec3 linear_from_srgb(vec3 srgb) {
    vec3 clamped = max(srgb, vec3(0.0));
    bvec3 cutoff = lessThanEqual(clamped, vec3(0.04045));
    vec3 lower = clamped / vec3(12.92);
    vec3 higher = pow((clamped + vec3(0.055)) / vec3(1.055), vec3(2.4));
    return mix(higher, lower, cutoff);
}

void main() {
    vec4 srgba = v_srgba * texture(u_tex, v_uv);
    if (srgb_target != 0u) {
        if (srgba.a > 0.0) {
            vec3 unmul = srgba.rgb / srgba.a;
            out_color = vec4(linear_from_srgb(unmul) * srgba.a, srgba.a);
        } else {
            out_color = vec4(linear_from_srgb(srgba.rgb), 0.0);
        }
    } else {
        out_color = srgba;
    }
}
