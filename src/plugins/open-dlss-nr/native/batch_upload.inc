// 仅针对固定版本 NR 图的初始化：每个张量写入独立的设备缓冲。
// 矩阵可能在录制 warmup 的过程中才产生，故把整批复制排在消费命令之前，
// 而不是直接插入正在录制的计算命令。同步上传只由当前准备线程发起。
namespace {
struct PendingCopies {
    VkCommandBuffer cmd = VK_NULL_HANDLE;
    VkDeviceSize used = 0;
    VkBuffer lastFill = VK_NULL_HANDLE;
};
thread_local PendingCopies pending;

void publishCopies(VkCommandBuffer cmd) {
    VkMemoryBarrier b{VK_STRUCTURE_TYPE_MEMORY_BARRIER};
    b.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    b.dstAccessMask = VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT;
    vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                         0, 1, &b, 0, nullptr, 0, nullptr);
}
void flushCopies(Context& context) {
    if (!pending.cmd) return;
    auto copy = pending.cmd;
    pending = {};
    publishCopies(copy);
    context.endAndSubmit(copy, true);
}
}
// 上游只在首次分配时清零，特征输入在预热之前连续清零两次，合并冗余写入。
void Context::fillZero(const Buffer& target) {
    if (!pending.cmd) pending.cmd = beginCommands();
    if (pending.lastFill != target.buffer) {
        vkCmdFillBuffer(pending.cmd, target.buffer, 0, VK_WHOLE_SIZE, 0);
        pending.lastFill = target.buffer;
    }
}
void Context::upload(const Buffer& target, const void* data, VkDeviceSize size, VkDeviceSize offset) {
    if (offset > target.size || size > target.size-offset) throw std::runtime_error("NR upload overflow");
    const auto* src = static_cast<const uint8_t*>(data);
    while (size) {
        if (pending.used >= staging_.size) flushCopies(*this);
        if (!pending.cmd) pending.cmd = beginCommands();
        const auto chunk = std::min(size, staging_.size-pending.used);
        memcpy(static_cast<uint8_t*>(staging_.mapped)+pending.used,src,size_t(chunk));
        VkBufferCopy region{pending.used,offset,chunk};
        vkCmdCopyBuffer(pending.cmd,staging_.buffer,target.buffer,1,&region);
        pending.used = (pending.used+chunk+3)&~VkDeviceSize(3);
        src += chunk;
        offset += chunk;
        size -= chunk;
    }
}
