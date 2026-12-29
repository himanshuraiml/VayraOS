/* `setjmp` keeps what a function has to leave as it was; `longjmp` goes back there. */
#ifdef __APPLE__
#define NAME(n) _##n
#else
#define NAME(n) n
#endif

.text
.globl NAME(vs_setjmp)
.globl NAME(vs_longjmp)

#ifdef __aarch64__
.balign 4
NAME(vs_setjmp):
    mov x2, sp
    stp x19, x20, [x0]
    stp x21, x22, [x0, #16]
    stp x23, x24, [x0, #32]
    stp x25, x26, [x0, #48]
    stp x27, x28, [x0, #64]
    stp x29, x30, [x0, #80]
    stp d8, d9, [x0, #96]
    stp d10, d11, [x0, #112]
    stp d12, d13, [x0, #128]
    stp d14, d15, [x0, #144]
    str x2, [x0, #160]
    mov w0, #0
    ret

.balign 4
NAME(vs_longjmp):
    ldp x19, x20, [x0]
    ldp x21, x22, [x0, #16]
    ldp x23, x24, [x0, #32]
    ldp x25, x26, [x0, #48]
    ldp x27, x28, [x0, #64]
    ldp x29, x30, [x0, #80]
    ldp d8, d9, [x0, #96]
    ldp d10, d11, [x0, #112]
    ldp d12, d13, [x0, #128]
    ldp d14, d15, [x0, #144]
    ldr x2, [x0, #160]
    mov sp, x2
    cmp w1, #0
    csinc w0, w1, wzr, ne
    ret
#else
NAME(vs_setjmp):
    movq %rbx, (%rdi)
    movq %rbp, 8(%rdi)
    movq %r12, 16(%rdi)
    movq %r13, 24(%rdi)
    movq %r14, 32(%rdi)
    movq %r15, 40(%rdi)
    leaq 8(%rsp), %rdx
    movq %rdx, 48(%rdi)
    movq (%rsp), %rdx
    movq %rdx, 56(%rdi)
    xorl %eax, %eax
    ret

NAME(vs_longjmp):
    movq (%rdi), %rbx
    movq 8(%rdi), %rbp
    movq 16(%rdi), %r12
    movq 24(%rdi), %r13
    movq 32(%rdi), %r14
    movq 40(%rdi), %r15
    movq 48(%rdi), %rsp
    movl %esi, %eax
    testl %eax, %eax
    jne 1f
    incl %eax
1:  jmpq *56(%rdi)
#endif
