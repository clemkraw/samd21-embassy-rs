/* SAMD21G18A, with an 8 KB bootloader at the start of flash: Arduino's SAM-BA
 * (MKR, Nano 33 IoT, Zero) and Adafruit's and Seeed's UF2 bootloaders (Feather
 * M0, XIAO) all take the same 8 KB. Without a bootloader, set ORIGIN to 0 and
 * LENGTH to 256K.
 */
MEMORY
{
  FLASH (rx) : ORIGIN = 0x00000000+0x2000, LENGTH = 0x00040000-0x2000
  RAM  (rwx) : ORIGIN = 0x20000000, LENGTH = 0x00008000
}
