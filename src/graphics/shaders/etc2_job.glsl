layout(push_constant) uniform Push {
  uint words[9];
  uint table[23];
} push;

const uint kBatchFlag = 2u;

bool Batched() { return (push.words[8] & kBatchFlag) != 0u; }

uint JobWord(uint i) {
  return Batched() ? src[push.table[gl_WorkGroupID.z] + i] : push.words[i];
}

uint JobLayer() { return Batched() ? 0u : gl_GlobalInvocationID.z; }
