# android_vendor_onyx_sensors

Snapdragon Sensor Core HAL for the Boox Go 7

## Using in a device tree

1. Add to local manifest together with hexagonrpc:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<manifest>
    ...
    <project name="go7-lineage/android_vendor_onyx_sensors" path="vendor/onyx/sensors" remote="github" revision="master" />
    <project name="linux-msm/hexagonrpc" path="external/hexagonrpc" remote="github" revision="refs/tags/v0.5.0" />
    ...
</manifest>
```

2. In `device.mk`, add `PRODUCT_PACKAGES += ssc-sensors`
3. In `BoardConfig.mk`, add `BOARD_VENDOR_SEPOLICY_DIRS += vendor/onyx/sensors/sepolicy`

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
