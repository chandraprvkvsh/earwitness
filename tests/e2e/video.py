"""Reads frame times and brightness from recorded video, through the playback file."""

import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst  # noqa: E402

from rig import started  # noqa: E402

Gst.init(None)


class Video:
    def __init__(self, meeting, part=1):
        path = meeting / f"derived/screen-{part:03}.mp4"
        pipeline = Gst.parse_launch(
            f"filesrc location={path} ! qtdemux ! h264parse ! avdec_h264 max-threads=2 ! videoconvertscale "
            "! video/x-raw,format=GRAY8,width=16,height=16 ! appsink name=out sync=false"
        )
        out = pipeline.get_by_name("out")
        pipeline.set_state(Gst.State.PLAYING)
        self.times, self.light = [], []
        while sample := out.emit("pull-sample"):
            buf = sample.get_buffer()
            data = buf.extract_dup(0, buf.get_size())
            self.times.append(buf.pts / 1e9)
            self.light.append(sum(data) / len(data))
        error = pipeline.get_bus().pop_filtered(Gst.MessageType.ERROR)
        pipeline.set_state(Gst.State.NULL)
        assert not error, error.parse_error()
        self.start = started(meeting, "screen")[part]
        self.first = self.times[0]
        self.end = self.start + self.times[-1] + 0.1
