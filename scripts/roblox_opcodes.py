"""Encode the opcodes of stock Luau bytecode as a Roblox client has them:
python scripts/roblox_opcodes.py INPUT.luaubc OUTPUT.luaubc

Each opcode byte is multiplied by 227 (mod 256), the inverse of the key 203
a decompiler reads such bytecode with; AUX words and everything else stay.
Test fixtures for what only Roblox bytecode shows are made with it.
"""
import struct
import sys

import bytecode_roundtrip


def encode(data: bytes) -> bytes:
    chunk = bytecode_roundtrip.parse_chunk(data, 1)
    out = bytearray(data)
    at = 0
    for proto in chunk.protos:
        if not proto.code:
            continue
        words = struct.pack(f"<{len(proto.code)}I", *proto.code)
        # Prototypes are stored in order, so each one's code follows the last.
        at = data.index(words, at)
        for insn in proto.insns:
            offset = at + 4 * insn[0]
            out[offset] = out[offset] * 227 & 0xFF
        at += len(words)
    return bytes(out)


if __name__ == "__main__":
    source, target = sys.argv[1:3]
    encoded = encode(open(source, "rb").read())
    # The key 203 reads back what the plain key read before.
    plain = bytecode_roundtrip.parse_chunk(open(source, "rb").read(), 1)
    again = bytecode_roundtrip.parse_chunk(encoded, 203)
    assert [p.insns for p in plain.protos] == [p.insns for p in again.protos]
    open(target, "wb").write(encoded)
