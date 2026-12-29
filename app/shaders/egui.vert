#version 450

layout(push_constant) uniform Parameters {
    vec2 screen_points;
    uint srgb_target;
    uint pad;
};

layout(location = 0) in vec2 a_pos;
layout(location = 1) in vec2 a_uv;
layout(location = 2) in vec4 a_srgba;

layout(location = 0) out vec2 v_uv;
layout(location = 1) out vec4 v_srgba;

void main() {
    gl_Position = vec4(
        2.0 * a_pos.x / screen_points.x - 1.0,
        2.0 * a_pos.y / screen_points.y - 1.0,
        0.0,
        1.0
    );
    v_uv = a_uv;
    v_srgba = a_srgba;
}
