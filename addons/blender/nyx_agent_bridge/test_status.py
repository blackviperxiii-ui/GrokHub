import unittest

from status import blender_version_string, cleave_installed, status_payload


class StatusPayloadTest(unittest.TestCase):
    def test_formats_blender_version_and_idle_bridge(self):
        self.assertEqual(blender_version_string((4, 2, 3)), "4.2.3")
        payload = status_payload(
            blender_version="4.2.3",
            bridge="idle",
            cleave_installed=False,
        )
        self.assertEqual(
            payload,
            {
                "found": True,
                "addon": "nyx_agent_bridge",
                "version": "4.2.3",
                "bridge": "idle",
                "cleaveInstalled": False,
            },
        )

    def test_detects_cleave_from_addon_ids_without_purchase(self):
        self.assertFalse(cleave_installed(["io_mesh_stl", "nyx_agent_bridge"]))
        self.assertTrue(cleave_installed(["Cleave"]))
        live = status_payload(
            blender_version="5.1.0",
            bridge="live",
            cleave_installed=True,
        )
        self.assertEqual(live["bridge"], "live")
        self.assertTrue(live["cleaveInstalled"])


if __name__ == "__main__":
    unittest.main()
