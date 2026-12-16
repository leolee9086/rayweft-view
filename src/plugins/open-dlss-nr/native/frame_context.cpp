// 上游演示程序在退出和 resize 时等待整个设备。宿主负责等待原生帧，
// 这里仅同步独立的上传队列，避免后台任务触碰另一个线程正在提交的 wgpu 队列。
#include "rw_nr_pass.h"
#define vkDeviceWaitIdle(device) vkQueueWaitIdle(context_->queue())
#include "rw_nr_pass.cpp"
