MEMORY {
  ITCM  (rwx) : ORIGIN = 0x00000000, LENGTH = 0x20000   /* 128 KB ITCM (4 FlexRAM banks) */
  DTCM  (rwx) : ORIGIN = 0x20000000, LENGTH = 0x60000   /* 384 KB DTCM (12 FlexRAM banks!) */
  OCRAM (rwx) : ORIGIN = 0x20220000, LENGTH = 0x21800   /* 134 KB code + rodata in OCRAM2 (safe above ROM stack); the
                                                           flash slot holding this image is 136 KB (0x3000..0x25000) */
  USBDMA(rwx) : ORIGIN = 0x20241800, LENGTH = 0x06800   /*  26 KB USB1 DMA buffers & dQH/dTD (~25.1 KB used; dQH 2 KB aligned) */
  SLOTS (rwx) : ORIGIN = 0x20248000, LENGTH = 0x38000   /* 224 KB Preset / Capture / IR Pools */
  /* External SDRAM CS0: cold code VMA. First 64 KB is reserved so the bump
   * allocator starts after the window. */
  SDRAM (rwx) : ORIGIN = 0x80000000, LENGTH = 0x10000   /* 64 KB cold window (exp); more later if needed */
  /* Load address for .text.cold only. Not in the OCRAM boot image: objcopy
   * removes the section. Keeping the LMA out of OCRAM is what lets this window
   * grow — the 134 KB OCRAM region is already full. */
  COLDLMA (r) : ORIGIN = 0x90000000, LENGTH = 0x10000
}

ENTRY(_start)

SECTIONS {
  /* Boot + firmware code placed in OCRAM2 at 0x20200040 (right after 64B IVT) */
  .text.boot 0x20220040 : {
    KEEP(*(.text.startup))
    *(.text.boot*)
    *(EXCLUDE_FILE(*nam_a2lite.o *qspi_ro.o *namb_reader.o) .text*)
    *(EXCLUDE_FILE(*nam_a2lite.o *qspi_ro.o *namb_reader.o) .rodata*)
    . = ALIGN(4);
  } > OCRAM

  /* NAM A2-Lite hot DSP engine placed in zero-wait ITCM (0x00000000) */
  .itcm 0x00000000 : {
    __itcm_start = .;
    *nam_a2lite.o(.text* .rodata*)
    *(.itcm*)
    . = ALIGN(4);
    __itcm_end = .;
  } > ITCM AT > OCRAM
  __itcm_lma = LOADADDR(.itcm);

  /* Uninitialised buffers in the free part of ITCM (zero-wait for the CPU, not in the image;
   * their owners clear them, e.g. fx_reset_state). */
  .noinit_itcm (NOLOAD) : {
    . = ALIGN(4);
    *(.noinit_itcm*)
    . = ALIGN(4);
  } > ITCM

  .data : {
    __data_start = .;
    *(.data*)
    . = ALIGN(4);
    __data_end = .;
  } > DTCM AT > OCRAM
  __data_lma = LOADADDR(.data);

  .bss (NOLOAD) : {
    __bss_start = .;
    *(.dtcm*)
    *(.bss*)
    *(COMMON)
    . = ALIGN(4);
    __bss_end = .;
  } > DTCM

  .usbdma (NOLOAD) : {
    __usbdma_start = .;
    *(.usbdma.dqh)
    *(.usbdma*)
    . = ALIGN(32);
    __usbdma_end = .;
  } > USBDMA

  /* Cold code executes from SDRAM. LMA is COLDLMA so the bytes are not charged
   * against the full OCRAM region. build_and_boot.py extracts this section and
   * parks it in OCRAM; the firmware copies it here after SEMC init. Do not
   * objcopy the whole ELF to a raw bin: COLDLMA would pad a huge gap. */
  .text.cold : {
    __cold_start = .;
    LONG(0x444C4F43);                 /* COLD_MAGIC at window base */
    KEEP(*(.coldtext*))
    KEEP(*(.coldrodata*))
    *qspi_ro.o(.text* .rodata*)
    *namb_reader.o(.text* .rodata*)
    . = ALIGN(4);
    __cold_end = .;
  } > SDRAM AT > COLDLMA
  __cold_lma = LOADADDR(.text.cold);
}
