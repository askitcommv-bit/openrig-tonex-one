#!/bin/bash
# Private PulseAudio with one 48 kHz null sink on its own socket (WSLg's server is down).
D=$HOME/pa-test
case "$1" in
start)
  mkdir -p $D
  export PULSE_RUNTIME_PATH=$D PULSE_STATE_PATH=$D PULSE_SERVER=unix:$D/native
  pulseaudio --kill >/dev/null 2>&1
  pulseaudio -n --daemonize=yes --exit-idle-time=-1 --use-pid-file=yes --log-target=file:$D/log.txt \
    --disallow-module-loading=no \
    -L "module-native-protocol-unix socket=$D/native auth-anonymous=1" \
    -L "module-null-sink sink_name=openrig_null rate=48000 channels=2 sink_properties=device.description=OpenRigNull" \
    -L "module-default-device-restore" || cat $D/log.txt
  sleep 1
  pactl set-default-sink openrig_null
  # The null sink renders in blocks of up to 2 s until a stream asks for low latency, so a
  # new stream can wait that long for its first period. A silent low-latency stream keeps it awake.
  nohup pacat --playback --latency-msec=5 --raw --format=s16le --rate=48000 --channels=2 /dev/zero >/dev/null 2>&1 &
  sleep 0.5
  pactl info | grep -E "Server Name|Server Version|Default Sink|Default Source|Default Sample"
  ;;
stop)
  pkill -f "pacat --playback --latency-msec=5" ;   PULSE_RUNTIME_PATH=$D pulseaudio --kill; echo stopped ;;
esac
