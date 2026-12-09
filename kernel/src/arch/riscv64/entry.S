    .section .text.entry, "ax"
    .globl _start
_start:
    .option push
    .option norvc
    j _start_real
    .option pop
    .word 0
    .dword {image_text_offset}
    .dword __kernel_end - _start
    .dword 0
    .word 2
    .word 0
    .dword 0
    .ascii "RISCV\0\0\0"
    .word 0x05435352
    .word 0
_start_real:
    csrw sie, zero
    csrci sstatus, 2
    # 只有获得启动权的 hart 才能使用启动栈和清零 BSS。
    li t1, 1
    la t2, boot_hart_claimed
    amoswap.w.aq t0, t1, (t2)
    bnez t0, .Lpark
    csrw satp, zero
    sfence.vma
    la sp, boot_stack_top
    la t0, __bss_start
    la t1, __bss_end
.Lclear_bss:
    bgeu t0, t1, .Lenter_rust
    sd zero, 0(t0)
    addi t0, t0, 8
    j .Lclear_bss
.Lenter_rust:
    # 清零过程只使用 t0/t1，a0 的 hart 编号和 a1 的设备树地址原样传给 Rust。
    fence.i
    tail kernel_main
.Lpark:
    wfi
    j .Lpark

    .section .data
    .balign 4
boot_hart_claimed:
    .word 0

    .section .bss.stack
    .balign 16
boot_stack_bottom:
    .space 65536
boot_stack_top:
