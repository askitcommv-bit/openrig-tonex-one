MEMORY {
  DTCM (rwx) : ORIGIN = 0x20000040, LENGTH = 0x7EC0
}

ENTRY(_start)

SECTIONS {
  .text : {
    KEEP(*(.text.startup))
    *(.text*)
    *(.rodata*)
  } > DTCM

  .data : {
    *(.data*)
  } > DTCM

  .bss (NOLOAD) : {
    __bss_start = .;
    *(.bss*)
    *(COMMON)
    __bss_end = .;
  } > DTCM
}
