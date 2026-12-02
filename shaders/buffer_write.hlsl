// SPDX-License-Identifier: MPL-2.0

RWByteAddressBuffer Data : register(u0);

cbuffer Parameters : register(b0)
{
    uint Phase;
};

[numthreads(64, 1, 1)]
void main(uint3 thread : SV_DispatchThreadID)
{
    uint offset = thread.y * 4096 + thread.x * 4 + (Phase == 0 ? 0 : 1024);
    uint value = Data.Load(offset);
    if (Phase == 0)
    {
        uint result = 0;
        for (uint shift = 0; shift < 32; shift += 8)
            result |= (((value >> shift) + 1) & 0xff) << shift;
        Data.Store(offset, result);
    }
    else
    {
        Data.Store(offset, value ^ 0xa5a5a5a5);
    }
}
