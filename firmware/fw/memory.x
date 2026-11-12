/*!
Linker script memory layout for the MINI nRF52840 (XIAO form factor) with the
Adafruit/Seeed UF2 bootloader.

The bootloader keeps the MBR and the S140 softdevice below `0x27000`, so the
application has to start there -- flashing an image linked at `0x0` overwrites
the softdevice and the board will not boot until the bootloader is re-flashed.
*/

MEMORY
{
  /* 0x27000 .. 0xDF000: below the bootloader and its settings page. */
  FLASH : ORIGIN = 0x00027000, LENGTH = 0xB8000
  /* The bootloader does not reserve RAM for the application. */
  RAM   : ORIGIN = 0x20000000, LENGTH = 0x40000
}

/* The bootloader's flash write buffer lives in RAM and is not marked in
   `end`/`_stack_end`; the region above `__ram_end` is left alone by the app. */
