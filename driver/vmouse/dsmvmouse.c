/*
 * DualSense Mouse — optional virtual HID mouse + legacy gamepad driver
 * (UMDF 2 + Virtual HID Framework).
 *
 * Builds as a "User Mode Driver (UMDF 2)" project (Visual Studio 2022 + WDK)
 * or with the MinGW/WDF build script in driver/safe-zone/scripts; see
 * driver/README.md for the exact steps and signing requirements.
 *
 * What it does:
 *   - creates a root-enumerated UMDF device (ROOT\DSMVMOUSE, INF in the same
 *     folder) that exposes the device interface GUID_DEVINTERFACE_DSM_VMOUSE;
 *   - creates ONE Virtual HID Framework device with two top-level collections
 *     (Report IDs are unique per descriptor):
 *       * Mouse (Report ID 1): 5 buttons, 16-bit relative X/Y, 8-bit wheel +
 *         AC Pan;
 *       * Game Pad (Report ID 2): 16 buttons, one POV hat, six absolute
 *         16-bit axes (X, Y, Z, Rx, Ry, Rz). Windows enumerates it as a
 *         generic HID game controller, so DirectInput and joyGetPosEx legacy
 *         games (e.g. NFS Underground 2) see a standard gamepad without
 *         needing a DualSense-specific driver;
 *   - accepts four IOCTLs from DualSenseMouse.exe (driver/dsm_vmouse_ioctl.h):
 *       IOCTL_DSM_VMOUSE_PING    -> returns DSM_VMOUSE_ABI_VERSION (2);
 *       IOCTL_DSM_VMOUSE_INPUT   -> submits one relative mouse report (ID 1);
 *       IOCTL_DSM_VMOUSE_GAMEPAD -> submits one absolute gamepad report (ID 2);
 *       IOCTL_DSM_VMOUSE_RESET   -> releases all mouse buttons and centers the
 *                                   gamepad (no stuck inputs after release).
 *
 * The driver never touches the real mouse/gamepad, installs no hooks, reads no
 * memory and does nothing unless the application opens the interface and sends
 * IOCTLs. Without the application it is idle.
 *
 * Threading / lifetime:
 *   All access to VhfHandle, VhfIoTarget, StartError and the start/stop state
 *   is serialized by ctx->Lock (a WDF wait lock, PASSIVE_LEVEL only). The VHF
 *   handle is only deleted after it has been detached from the device context
 *   under the lock, so an IOCTL can never submit a report to a freed handle.
 *   The VHF start work item takes the same lock for its whole run and bails
 *   out if the device is already stopping, so it cannot create a VHF device
 *   after EvtDeviceReleaseHardware has completed.
 */

#define WIN32_NO_STATUS
#include <windows.h>
#undef WIN32_NO_STATUS
#include <ntstatus.h>
#include <wdf.h>
#include <vhf.h>
#include <initguid.h>
#include "..\dsm_vmouse_ioctl.h"

#define DSM_VMOUSE_REPORT_ID 1u
#define DSM_VMOUSE_REPORT_BYTES 8u /* report id + buttons + X(2) + Y(2) + wheel + hwheel */
#define DSM_VMOUSE_GAMEPAD_REPORT_ID 2u
#define DSM_VMOUSE_GAMEPAD_REPORT_BYTES 16u /* id + buttons(2) + hat/pad + 6 axes(12) */
#define DSM_VMOUSE_VID 0x1209u
#define DSM_VMOUSE_PID 0x0001u
#define DSM_VMOUSE_VER 0x0110u

/*
 * HID report descriptor: two top-level collections.
 *
 * Mouse TLC (Report ID 1):
 *   byte 0: Report ID (1)
 *   byte 1: buttons 1..5 (bits 0..4), 3 padding bits
 *   bytes 2..3: X, signed 16-bit little-endian, relative
 *   bytes 4..5: Y, signed 16-bit little-endian, relative
 *   byte 6: wheel, signed 8-bit, relative
 *   byte 7: AC Pan (horizontal wheel), signed 8-bit, relative
 *
 * Game Pad TLC (Report ID 2):
 *   byte 0: Report ID (2)
 *   bytes 1..2: buttons 1..16, absolute (bit 0 = Button 1)
 *   byte 3: low nibble = hat switch 0..7 (null state 8 = centered),
 *           high nibble = 4-bit constant padding
 *   bytes 4..15: X, Y, Z, Rx, Ry, Rz, 16-bit absolute 0..65535 each
 *
 * Windows' HID class driver (mshidumdf + hidclass) splits the two TLCs into
 * two child HID collections: "HID-compliant mouse" and "HID-compliant game
 * controller". Splitting them lets old DirectInput/joyGetPosEx games see a
 * standard gamepad while the existing mouse path is unchanged.
 */
static const UCHAR g_DsmReportDescriptor[] = {
    0x05, 0x01,             /* Usage Page (Generic Desktop) */
    0x09, 0x02,             /* Usage (Mouse) */
    0xA1, 0x01,             /* Collection (Application) */
    0x85, DSM_VMOUSE_REPORT_ID,
    0x09, 0x01,             /*   Usage (Pointer) */
    0xA1, 0x00,             /*   Collection (Physical) */
    0x05, 0x09,             /*     Usage Page (Button) */
    0x19, 0x01,             /*     Usage Minimum (Button 1) */
    0x29, 0x05,             /*     Usage Maximum (Button 5) */
    0x15, 0x00,             /*     Logical Minimum (0) */
    0x25, 0x01,             /*     Logical Maximum (1) */
    0x75, 0x01,             /*     Report Size (1) */
    0x95, 0x05,             /*     Report Count (5) */
    0x81, 0x02,             /*     Input (Data, Variable, Absolute) */
    0x75, 0x03,             /*     Report Size (3) */
    0x95, 0x01,             /*     Report Count (1) */
    0x81, 0x01,             /*     Input (Constant) */
    0x05, 0x01,             /*     Usage Page (Generic Desktop) */
    0x09, 0x30,             /*     Usage (X) */
    0x09, 0x31,             /*     Usage (Y) */
    0x16, 0x01, 0x80,       /*     Logical Minimum (-32767) */
    0x26, 0xFF, 0x7F,       /*     Logical Maximum (32767) */
    0x75, 0x10,             /*     Report Size (16) */
    0x95, 0x02,             /*     Report Count (2) */
    0x81, 0x06,             /*     Input (Data, Variable, Relative) */
    0x09, 0x38,             /*     Usage (Wheel) */
    0x05, 0x0C,             /*     Usage Page (Consumer) */
    0x0A, 0x38, 0x02,       /*     Usage (AC Pan) */
    0x15, 0x81,             /*     Logical Minimum (-127) */
    0x25, 0x7F,             /*     Logical Maximum (127) */
    0x75, 0x08,             /*     Report Size (8) */
    0x95, 0x02,             /*     Report Count (2) */
    0x81, 0x06,             /*     Input (Data, Variable, Relative) */
    0xC0,                   /*   End Collection (Physical) */
    0xC0,                   /* End Collection (Application: Mouse) */

    /* ---- Top-level collection 2: standard Game Pad (Report ID 2) ---- */
    0x05, 0x01,             /* Usage Page (Generic Desktop) */
    0x09, 0x05,             /* Usage (Game Pad) */
    0xA1, 0x01,             /* Collection (Application) */
    0x85, DSM_VMOUSE_GAMEPAD_REPORT_ID,
    0x05, 0x09,             /*   Usage Page (Button) */
    0x19, 0x01,             /*   Usage Minimum (Button 1) */
    0x29, 0x10,             /*   Usage Maximum (Button 16) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    0x25, 0x01,             /*   Logical Maximum (1) */
    0x75, 0x01,             /*   Report Size (1) */
    0x95, 0x10,             /*   Report Count (16) */
    0x81, 0x02,             /*   Input (Data, Variable, Absolute) */
    0x05, 0x01,             /*   Usage Page (Generic Desktop) */
    0x09, 0x39,             /*   Usage (Hat Switch) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    0x25, 0x07,             /*   Logical Maximum (7) */
    0x35, 0x00,             /*   Physical Minimum (0) */
    0x46, 0x3B, 0x01,       /*   Physical Maximum (315) */
    0x65, 0x14,             /*   Unit (Eng Rot: Degrees) */
    0x75, 0x04,             /*   Report Size (4) */
    0x95, 0x01,             /*   Report Count (1) */
    0x81, 0x42,             /*   Input (Data, Variable, Absolute, Null State) */
    0x65, 0x00,             /*   Unit (None) */
    0x75, 0x04,             /*   Report Size (4) */
    0x95, 0x01,             /*   Report Count (1) */
    0x81, 0x03,             /*   Input (Constant, Variable, Absolute) padding */
    0x09, 0x30,             /*   Usage (X) */
    0x09, 0x31,             /*   Usage (Y) */
    0x09, 0x32,             /*   Usage (Z) */
    0x09, 0x33,             /*   Usage (Rx) */
    0x09, 0x34,             /*   Usage (Ry) */
    0x09, 0x35,             /*   Usage (Rz) */
    0x15, 0x00,             /*   Logical Minimum (0) */
    /* 65535 needs the 4-byte HID logical-maximum encoding: the 2-byte form
       0xFF 0xFF is read as signed -1 by the Windows HID parser, leaving the
       axes stuck with the buttons' previous logical maximum (1) and making
       DirectInput quantize every axis to 0/65535. */
    0x27, 0xFF, 0xFF, 0x00, 0x00, /* Logical Maximum (65535) */
    0x75, 0x10,             /*   Report Size (16) */
    0x95, 0x06,             /*   Report Count (6) */
    0x81, 0x02,             /*   Input (Data, Variable, Absolute) */
    0xC0                    /* End Collection (Application: Game Pad) */
};

typedef struct _DSM_DEVICE_CONTEXT {
    VHFHANDLE   VhfHandle;
    WDFIOTARGET VhfIoTarget;
    WDFWORKITEM StartWorkItem;
    NTSTATUS    StartError;
    WDFWAITLOCK Lock;
    BOOLEAN     Stopping;
    BOOLEAN     StartInProgress;
} DSM_DEVICE_CONTEXT, *PDSM_DEVICE_CONTEXT;

WDF_DECLARE_CONTEXT_TYPE_WITH_NAME(DSM_DEVICE_CONTEXT, DsmGetDeviceContext)

EVT_WDF_DRIVER_DEVICE_ADD          DsmEvtDeviceAdd;
EVT_WDF_DEVICE_D0_ENTRY            DsmEvtD0Entry;
EVT_WDF_DEVICE_RELEASE_HARDWARE    DsmEvtReleaseHardware;
EVT_WDF_WORKITEM                   DsmEvtStartWorkItem;
EVT_WDF_IO_QUEUE_IO_DEVICE_CONTROL DsmEvtIoDeviceControl;

NTSTATUS DriverEntry(_In_ PDRIVER_OBJECT DriverObject, _In_ PUNICODE_STRING RegistryPath)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, DsmEvtDeviceAdd);
    return WdfDriverCreate(DriverObject, RegistryPath, WDF_NO_OBJECT_ATTRIBUTES, &config,
                           WDF_NO_HANDLE);
}

NTSTATUS DsmEvtDeviceAdd(_In_ WDFDRIVER Driver, _Inout_ PWDFDEVICE_INIT DeviceInit)
{
    WDF_PNPPOWER_EVENT_CALLBACKS pnp;
    WDF_OBJECT_ATTRIBUTES attrs;
    WDF_WORKITEM_CONFIG wiConfig;
    WDF_OBJECT_ATTRIBUTES wiAttrs;
    WDF_IO_QUEUE_CONFIG queueConfig;
    WDFDEVICE device;
    PDSM_DEVICE_CONTEXT ctx;
    NTSTATUS status;

    UNREFERENCED_PARAMETER(Driver);

    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnp);
    pnp.EvtDeviceD0Entry = DsmEvtD0Entry;
    pnp.EvtDeviceReleaseHardware = DsmEvtReleaseHardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(DeviceInit, &pnp);

    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attrs, DSM_DEVICE_CONTEXT);
    status = WdfDeviceCreate(&DeviceInit, &attrs, &device);
    if (!NT_SUCCESS(status)) {
        return status;
    }
    ctx = DsmGetDeviceContext(device);
    ctx->VhfHandle = NULL;
    ctx->VhfIoTarget = NULL;
    ctx->StartWorkItem = NULL;
    ctx->StartError = STATUS_DEVICE_NOT_READY;
    ctx->Stopping = FALSE;
    ctx->StartInProgress = FALSE;

    /* Serializes VHF handle lifetime, the start work item and IOCTL submits. */
    status = WdfWaitLockCreate(WDF_NO_OBJECT_ATTRIBUTES, &ctx->Lock);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /* Device interface used by DualSenseMouse.exe (CreateFile + DeviceIoControl).
       The INF's DDInstall.HW section restricts the device ACL to
       SYSTEM/Administrators/Interactive Users ("Security" REG_SZ). */
    status = WdfDeviceCreateDeviceInterface(device, &GUID_DEVINTERFACE_DSM_VMOUSE, NULL);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /* VhfCreate must be called at PASSIVE_LEVEL. The work item is enqueued on
       the first D0 entry; it is serialized with release/IOCTL via ctx->Lock. */
    WDF_WORKITEM_CONFIG_INIT(&wiConfig, DsmEvtStartWorkItem);
    WDF_OBJECT_ATTRIBUTES_INIT(&wiAttrs);
    wiAttrs.ParentObject = device;
    status = WdfWorkItemCreate(&wiConfig, &wiAttrs, &ctx->StartWorkItem);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_IO_QUEUE_CONFIG_INIT_DEFAULT_QUEUE(&queueConfig, WdfIoQueueDispatchParallel);
    queueConfig.EvtIoDeviceControl = DsmEvtIoDeviceControl;
    return WdfIoQueueCreate(device, &queueConfig, WDF_NO_OBJECT_ATTRIBUTES, WDF_NO_HANDLE);
}

NTSTATUS DsmEvtD0Entry(_In_ WDFDEVICE Device, _In_ WDF_POWER_DEVICE_STATE PreviousState)
{
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(Device);
    BOOLEAN enqueue = FALSE;

    UNREFERENCED_PARAMETER(PreviousState);

    WdfWaitLockAcquire(ctx->Lock, NULL);
    ctx->Stopping = FALSE;
    if (ctx->VhfHandle == NULL && !ctx->StartInProgress) {
        ctx->StartInProgress = TRUE;
        enqueue = TRUE;
    }
    WdfWaitLockRelease(ctx->Lock);

    if (enqueue && ctx->StartWorkItem != NULL) {
        WdfWorkItemEnqueue(ctx->StartWorkItem);
    }
    return STATUS_SUCCESS;
}

VOID DsmEvtStartWorkItem(_In_ WDFWORKITEM WorkItem)
{
    WDFDEVICE device = (WDFDEVICE)WdfWorkItemGetParentObject(WorkItem);
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(device);
    WDF_OBJECT_ATTRIBUTES targetAttrs;
    WDF_IO_TARGET_OPEN_PARAMS openParams;
    WDFIOTARGET ioTarget = NULL;
    BOOLEAN targetOpened = FALSE;
    HANDLE fileHandle;
    VHF_CONFIG vhfConfig;
    VHFHANDLE vhfHandle = NULL;
    NTSTATUS status;

    /* Hold the lifecycle lock for the whole start sequence. ReleaseHardware
       takes the same lock before it detaches/deletes handles, so either the
       work item completes first (then ReleaseHardware deletes the handle) or
       ReleaseHardware sets Stopping first (then the check below bails out). */
    WdfWaitLockAcquire(ctx->Lock, NULL);

    if (ctx->Stopping || ctx->VhfHandle != NULL) {
        ctx->StartInProgress = FALSE;
        WdfWaitLockRelease(ctx->Lock);
        return;
    }

    WDF_OBJECT_ATTRIBUTES_INIT(&targetAttrs);
    targetAttrs.ParentObject = device;
    status = WdfIoTargetCreate(device, &targetAttrs, &ioTarget);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }

    WDF_IO_TARGET_OPEN_PARAMS_INIT_OPEN_BY_FILE(&openParams, NULL);
    status = WdfIoTargetOpen(ioTarget, &openParams);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }
    targetOpened = TRUE;

    fileHandle = WdfIoTargetWdmGetTargetFileHandle(ioTarget);
    if (fileHandle == NULL || fileHandle == INVALID_HANDLE_VALUE) {
        status = STATUS_INVALID_HANDLE;
        goto Exit;
    }

    /* UMDF 2 form of VHF_CONFIG_INIT: file handle + report descriptor. */
    VHF_CONFIG_INIT(&vhfConfig, fileHandle, (USHORT)sizeof(g_DsmReportDescriptor),
                    (PUCHAR)g_DsmReportDescriptor);
    vhfConfig.VendorID = DSM_VMOUSE_VID;
    vhfConfig.ProductID = DSM_VMOUSE_PID;
    vhfConfig.VersionNumber = DSM_VMOUSE_VER;

    status = VhfCreate(&vhfConfig, &vhfHandle);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }
    status = VhfStart(vhfHandle);
    if (!NT_SUCCESS(status)) {
        goto Exit;
    }

    ctx->VhfIoTarget = ioTarget;
    ctx->VhfHandle = vhfHandle;
    ioTarget = NULL;   /* owned by ctx now */
    vhfHandle = NULL;

Exit:
    if (vhfHandle != NULL) {
        VhfDelete(vhfHandle, TRUE);
    }
    if (ioTarget != NULL) {
        if (targetOpened) {
            WdfIoTargetClose(ioTarget);
        }
        WdfObjectDelete(ioTarget);
    }
    ctx->StartError = status;
    ctx->StartInProgress = FALSE;
    WdfWaitLockRelease(ctx->Lock);
}

NTSTATUS DsmEvtReleaseHardware(_In_ WDFDEVICE Device, _In_ WDFCMRESLIST ResourcesTranslated)
{
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(Device);
    VHFHANDLE vhfHandle;
    WDFIOTARGET ioTarget;

    UNREFERENCED_PARAMETER(ResourcesTranslated);

    /* Detach handles under the lock. Any in-flight IOCTL submit holds the same
       lock and finishes before this section; after the handles are cleared no
       new submit can reach VHF. A queued start work item will observe
       Stopping == TRUE when it runs and exit without creating anything. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    ctx->Stopping = TRUE;
    vhfHandle = ctx->VhfHandle;
    ioTarget = ctx->VhfIoTarget;
    ctx->VhfHandle = NULL;
    ctx->VhfIoTarget = NULL;
    ctx->StartError = STATUS_DEVICE_NOT_READY;
    WdfWaitLockRelease(ctx->Lock);

    /* VhfDelete(Wait=TRUE) requires PASSIVE_LEVEL, as does this callback. */
    if (vhfHandle != NULL) {
        VhfDelete(vhfHandle, TRUE);
    }
    if (ioTarget != NULL) {
        WdfIoTargetClose(ioTarget);
        WdfObjectDelete(ioTarget);
    }
    return STATUS_SUCCESS;
}

/* Build the 8-byte HID input report from the 12-byte user-mode structure. */
static VOID DsmBuildReport(_In_ const DSM_VMOUSE_INPUT *in, _Out_writes_(DSM_VMOUSE_REPORT_BYTES) UCHAR *report)
{
    INT16 dx = 0;
    INT16 dy = 0;
    UCHAR buttons;
    INT8 wheel = 0;
    INT8 hwheel = 0;

    if (in->dx > 32767) dx = 32767;
    else if (in->dx < -32767) dx = -32767;
    else dx = (INT16)in->dx;

    if (in->dy > 32767) dy = 32767;
    else if (in->dy < -32767) dy = -32767;
    else dy = (INT16)in->dy;

    buttons = (UCHAR)(in->buttons & 0x1Fu);
    if (in->wheel > 120) wheel = 120;
    else if (in->wheel < -120) wheel = -120;
    else wheel = in->wheel;
    if (in->hwheel > 120) hwheel = 120;
    else if (in->hwheel < -120) hwheel = -120;
    else hwheel = in->hwheel;

    report[0] = (UCHAR)DSM_VMOUSE_REPORT_ID;
    report[1] = buttons;
    report[2] = (UCHAR)(dx & 0xFF);
    report[3] = (UCHAR)((dx >> 8) & 0xFF);
    report[4] = (UCHAR)(dy & 0xFF);
    report[5] = (UCHAR)((dy >> 8) & 0xFF);
    report[6] = (UCHAR)wheel;
    report[7] = (UCHAR)hwheel;
}

static NTSTATUS DsmSubmitInput(_In_ PDSM_DEVICE_CONTEXT ctx, _In_ const DSM_VMOUSE_INPUT *in)
{
    UCHAR report[DSM_VMOUSE_REPORT_BYTES];
    HID_XFER_PACKET packet;
    NTSTATUS status;

    DsmBuildReport(in, report);
    RtlZeroMemory(&packet, sizeof(packet));
    packet.reportId = DSM_VMOUSE_REPORT_ID;
    packet.reportBuffer = report;
    packet.reportBufferLen = DSM_VMOUSE_REPORT_BYTES;

    /* The wait lock keeps VhfHandle alive for the duration of the VHF call:
       ReleaseHardware must acquire the same lock before detaching/deleting it. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    if (ctx->VhfHandle == NULL) {
        status = (ctx->StartError != STATUS_SUCCESS) ? ctx->StartError : STATUS_DEVICE_NOT_READY;
    } else {
        status = VhfReadReportSubmit(ctx->VhfHandle, &packet);
    }
    WdfWaitLockRelease(ctx->Lock);
    return status;
}

/* Build the 16-byte HID Game Pad report (Report ID 2) from user mode. */
static VOID DsmBuildGamepadReport(_In_ const DSM_VMOUSE_GAMEPAD_INPUT *in,
                                  _Out_writes_(DSM_VMOUSE_GAMEPAD_REPORT_BYTES) UCHAR *report)
{
    UCHAR hat = (in->hat <= (UCHAR)DSM_HAT_CENTERED) ? in->hat : (UCHAR)DSM_HAT_CENTERED;

    report[0] = (UCHAR)DSM_VMOUSE_GAMEPAD_REPORT_ID;
    report[1] = (UCHAR)(in->buttons & 0xFF);
    report[2] = (UCHAR)((in->buttons >> 8) & 0xFF);
    report[3] = (UCHAR)(hat & 0x0F); /* high nibble: constant padding */
    report[4] = (UCHAR)(in->x & 0xFF);
    report[5] = (UCHAR)((in->x >> 8) & 0xFF);
    report[6] = (UCHAR)(in->y & 0xFF);
    report[7] = (UCHAR)((in->y >> 8) & 0xFF);
    report[8] = (UCHAR)(in->z & 0xFF);
    report[9] = (UCHAR)((in->z >> 8) & 0xFF);
    report[10] = (UCHAR)(in->rx & 0xFF);
    report[11] = (UCHAR)((in->rx >> 8) & 0xFF);
    report[12] = (UCHAR)(in->ry & 0xFF);
    report[13] = (UCHAR)((in->ry >> 8) & 0xFF);
    report[14] = (UCHAR)(in->rz & 0xFF);
    report[15] = (UCHAR)((in->rz >> 8) & 0xFF);
}

static NTSTATUS DsmSubmitGamepad(_In_ PDSM_DEVICE_CONTEXT ctx, _In_ const DSM_VMOUSE_GAMEPAD_INPUT *in)
{
    UCHAR report[DSM_VMOUSE_GAMEPAD_REPORT_BYTES];
    HID_XFER_PACKET packet;
    NTSTATUS status;

    DsmBuildGamepadReport(in, report);
    RtlZeroMemory(&packet, sizeof(packet));
    packet.reportId = DSM_VMOUSE_GAMEPAD_REPORT_ID;
    packet.reportBuffer = report;
    packet.reportBufferLen = DSM_VMOUSE_GAMEPAD_REPORT_BYTES;

    /* Same lifetime lock as DsmSubmitInput: VhfDelete in ReleaseHardware
       cannot run while a gamepad report is being submitted. */
    WdfWaitLockAcquire(ctx->Lock, NULL);
    if (ctx->VhfHandle == NULL) {
        status = (ctx->StartError != STATUS_SUCCESS) ? ctx->StartError : STATUS_DEVICE_NOT_READY;
    } else {
        status = VhfReadReportSubmit(ctx->VhfHandle, &packet);
    }
    WdfWaitLockRelease(ctx->Lock);
    return status;
}

VOID DsmEvtIoDeviceControl(_In_ WDFQUEUE Queue, _In_ WDFREQUEST Request,
                           _In_ size_t OutputBufferLength, _In_ size_t InputBufferLength,
                           _In_ ULONG IoControlCode)
{
    WDFDEVICE device = WdfIoQueueGetDevice(Queue);
    PDSM_DEVICE_CONTEXT ctx = DsmGetDeviceContext(device);
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;

    switch (IoControlCode) {
    case IOCTL_DSM_VMOUSE_PING: {
        PUINT32 out = NULL;
        if (OutputBufferLength < sizeof(UINT32)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveOutputBuffer(Request, sizeof(UINT32), (PVOID *)&out, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        *out = DSM_VMOUSE_ABI_VERSION;
        WdfRequestSetInformation(Request, sizeof(UINT32));
        break;
    }

    case IOCTL_DSM_VMOUSE_INPUT: {
        PDSM_VMOUSE_INPUT in = NULL;
        if (InputBufferLength < sizeof(DSM_VMOUSE_INPUT)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveInputBuffer(Request, sizeof(DSM_VMOUSE_INPUT), (PVOID *)&in, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->flags != 0) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        status = DsmSubmitInput(ctx, in);
        break;
    }

    case IOCTL_DSM_VMOUSE_GAMEPAD: {
        PDSM_VMOUSE_GAMEPAD_INPUT in = NULL;
        if (InputBufferLength < sizeof(DSM_VMOUSE_GAMEPAD_INPUT)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveInputBuffer(Request, sizeof(DSM_VMOUSE_GAMEPAD_INPUT), (PVOID *)&in, NULL);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->flags != 0 || in->hat > (UINT8)DSM_HAT_CENTERED) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        status = DsmSubmitGamepad(ctx, in);
        break;
    }

    case IOCTL_DSM_VMOUSE_RESET: {
        DSM_VMOUSE_INPUT zero;
        DSM_VMOUSE_GAMEPAD_INPUT neutral;
        NTSTATUS mouseStatus;

        RtlZeroMemory(&zero, sizeof(zero));
        mouseStatus = DsmSubmitInput(ctx, &zero);

        RtlZeroMemory(&neutral, sizeof(neutral));
        neutral.hat = (UINT8)DSM_HAT_CENTERED;
        neutral.x = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.y = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.z = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.rx = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.ry = (UINT16)DSM_GAMEPAD_AXIS_MID;
        neutral.rz = (UINT16)DSM_GAMEPAD_AXIS_MID;
        status = DsmSubmitGamepad(ctx, &neutral);
        if (!NT_SUCCESS(mouseStatus)) {
            /* Preserve the mouse error, but both reports were attempted so
               neither stuck buttons nor a stuck axis can survive RESET. */
            status = mouseStatus;
        }
        break;
    }

    default:
        status = STATUS_INVALID_DEVICE_REQUEST;
        break;
    }

    WdfRequestComplete(Request, status);
}
