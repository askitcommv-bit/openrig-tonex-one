MEMORY {
  ITCM  (rwx) : ORIGIN = 0x00000000, LENGTH = 0x20000   /* 128 KB ITCM (4 FlexRAM banks) */
  DTCM  (rwx) : ORIGIN = 0x20000000, LENGTH = 0x60000   /* 384 KB DTCM (12 FlexRAM banks!) */
  OCRAM (rwx) : ORIGIN = 0x20220000, LENGTH = 0x22000   /* 136 KB code + rodata in OCRAM2 (safe above ROM stack): all of
                                                           the flash slot that holds this image (0x3000..0x25000) */
  USBDMA(rwx) : ORIGIN = 0x20242000, LENGTH = 0x06000   /*  24 KB USB1 DMA buffers & dQH/dTD (~16 KB used since the tuner
                                                           buffers moved to ITCM; dQH 2 KB aligned) */
  SLOTS (rwx) : ORIGIN = 0x20248000, LENGTH = 0x38000   /* 224 KB: 0x20248000..0x2027BFFF is boot-only cold
                                                           staging (reclaimed from OCRAM2 preset pools in v1.4.0) */
  /* External SDRAM CS0: cold code VMA. The first 256 KB are reserved so the bump
   * allocator starts after the window (128 KB until v1.3.83; sdram.h SDRAM_COLD_RESERVE). */
  SDRAM (rwx) : ORIGIN = 0x80000000, LENGTH = 0x40000   /* 256 KB cold window (v1.4.0) */
  /* OCRAM2 cold staging, free once sdram_init has copied the blob out: .ext_ocram code, then
   * ocram_alloc() buffers. Ends below the ROM stack and the preload / flash-boot flags. */
  XOCRAM(rwx) : ORIGIN = 0x20248000, LENGTH = 0x34000
  /* Load address for .text.cold only. Not in the OCRAM boot image: objcopy
   * removes the section. Keeping the LMA out of OCRAM is what lets this window
   * grow - the 136 KB OCRAM region is already full. */
  COLDLMA (r) : ORIGIN = 0x90000000, LENGTH = 0x40000   /* the whole blob (SDRAM + ITCM parts): the
                                                           256 KB flash slot (cold.h COLD_FLASH_MAX). A
                                                           RAM boot's staging holds 213,024 B:
                                                           build_and_boot.py checks it */
}

ENTRY(_start)

SECTIONS {
  /* Boot + firmware code placed in OCRAM2 at 0x20200040 (right after 64B IVT) */
  .text.boot 0x20220040 : {
    KEEP(*(.text.startup))
    *(.text.boot*)
    *(EXCLUDE_FILE(*nam_a2lite.o *qspi_ro.o *namb_reader.o *nam_loader.o *ptype.o) .text*)
    *(EXCLUDE_FILE(*nam_a2lite.o *qspi_ro.o *namb_reader.o *nam_loader.o *ptype.o) .rodata*)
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

  .bss (NOLOAD) : {
    __bss_start = .;
    *usb_host.o(.bss*)
    *board.o(.dtcm*)
    *(.dtcm*)
    *(.bss*)
    *(COMMON)
    . = ALIGN(4);
    __bss_end = .;
  } > DTCM

  .data : {
    __data_start = .;
    *(.data*)
    . = ALIGN(4);
    __data_end = .;
  } > DTCM AT > OCRAM
  __data_lma = LOADADDR(.data);

  .usbdma (NOLOAD) : {
    __usbdma_start = .;
    *(.usbdma.saiaudio)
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
    *nam_loader.o(.text* .rodata*)
    *ptype.o(.text* .rodata*)
    . = ALIGN(4);
    __cold_end = .;
  } > SDRAM AT > COLDLMA
  __cold_lma = LOADADDR(.text.cold);

  /* Hot code that rides in the cold blob, right after the SDRAM part, and runs from ITCM. The
   * boot image (OCRAM) is full, but ITCM past .noinit_itcm is free: sdram_init copies these bytes
   * there from the same source as the cold code, so they cost neither OCRAM nor the 64 KB SDRAM
   * window. Code marked EXT_ITCM (cold.h) runs only once ext_itcm_ready() says it was copied.
   * The input name must not start with .itcm, or .itcm above takes it into the boot image. */
  .ext_itcm : ALIGN(4) {
    __ext_itcm_start = .;
    LONG(0x58544349);                 /* EXT_ITCM_MAGIC "ICTX" */
    *(.extitcm*)
    . = ALIGN(4);
    __ext_itcm_end = .;
  } > ITCM AT > COLDLMA
  __ext_itcm_lma = LOADADDR(.ext_itcm);

  /* Hot code that rides in the cold blob after .ext_itcm and runs from OCRAM2 (cached, far faster
   * to refill than SDRAM). sdram_init copies it over the staging area once the rest is out. */
  .ext_ocram : ALIGN(4) {
    __ext_ocram_start = .;
    LONG(0x4D41524F);                 /* EXT_OCRAM_MAGIC "ORAM" */
    *(.extocram*)
    . = ALIGN(32);
    __ext_ocram_end = .;
  } > XOCRAM AT > COLDLMA
  __ext_ocram_lma = LOADADDR(.ext_ocram);
}
