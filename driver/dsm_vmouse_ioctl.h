/*
 * DualSense Mouse — shared user-mode <-> driver protocol.
 *
 * This header is the single source of truth for the IOCTL contract between
 * the application (src/driver.rs) and the virtual mouse driver
 * (driver/vmouse/dsmvmouse.c). Keep both sides in sync:
 *   GUID_DEVINTERFACE_DSM_VMOUSE  {6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41}
 *   IOCTL_DSM_VMOUSE_PING         0x00222000
 *   IOCTL_DSM_VMOUSE_INPUT        0x00222004
 *   IOCTL_DSM_VMOUSE_RESET        0x00222008
 *   struct dsm_vmouse_input       12 bytes
 */
#ifndef DSM_VMOUSE_IOCTL_H
#define DSM_VMOUSE_IOCTL_H

#include <guiddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* {6b1f9c2e-3d4a-4c8b-9f61-2a7d5e0c8a41} */
DEFINE_GUID(GUID_DEVINTERFACE_DSM_VMOUSE,
            0x6b1f9c2e, 0x3d4a, 0x4c8b, 0x9f, 0x61, 0x2a, 0x7d, 0x5e, 0x0c, 0x8a, 0x41);

#define DSM_VMOUSE_ABI_VERSION 1u

/* CTL_CODE(FILE_DEVICE_UNKNOWN=0x22, function, METHOD_BUFFERED=0, FILE_ANY_ACCESS=0) */
#define DSM_VMOUSE_CTL_CODE(function) \
    (((0x22u) << 16) | (((function) & 0x0FFFu) << 2))

#define IOCTL_DSM_VMOUSE_PING   DSM_VMOUSE_CTL_CODE(0x800) /* out: u32 ABI version */
#define IOCTL_DSM_VMOUSE_INPUT  DSM_VMOUSE_CTL_CODE(0x801) /* in:  struct dsm_vmouse_input */
#define IOCTL_DSM_VMOUSE_RESET  DSM_VMOUSE_CTL_CODE(0x802) /* releases every button */

/* Button bits in dsm_vmouse_input.buttons */
#define DSM_BTN_LEFT     0x01u
#define DSM_BTN_RIGHT    0x02u
#define DSM_BTN_MIDDLE   0x04u
#define DSM_BTN_BACK     0x08u
#define DSM_BTN_FORWARD  0x10u

#pragma pack(push, 1)
typedef struct _DSM_VMOUSE_INPUT {
    /* Relative movement in HID units (the driver clamps each report to +-32767). */
    INT32 dx;
    INT32 dy;
    /* Absolute button state: a bit set = button held, clear = released. */
    UINT8 buttons;
    /* Wheel / horizontal wheel in WHEEL_DELTA units (typically +-120 per notch). */
    INT8  wheel;
    INT8  hwheel;
    /* Reserved, must be 0. */
    UINT8 flags;
} DSM_VMOUSE_INPUT, *PDSM_VMOUSE_INPUT;
#pragma pack(pop)

#ifdef __cplusplus
}
#endif

#endif /* DSM_VMOUSE_IOCTL_H */
