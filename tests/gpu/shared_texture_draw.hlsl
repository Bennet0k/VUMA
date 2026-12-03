// SPDX-License-Identifier: MPL-2.0

float4 vertex_main(uint vertex : SV_VertexID) : SV_Position
{
    const float2 positions[3] = { float2(-1, -1), float2(-1, 3), float2(3, -1) };
    return float4(positions[vertex], 0, 1);
}

float4 pixel_main(float4 position : SV_Position) : SV_Target
{
    bool odd = ((uint(position.x) + uint(position.y)) & 1u) != 0;
    return odd ? float4(0, 1, 1, 1) : float4(1, 0, 0, 1);
}
