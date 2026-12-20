project('soundtouch', 'cpp', version: '2.3.3')

soundtouch_sources = files(
    'source/SoundTouch/AAFilter.cpp',
    'source/SoundTouch/FIFOSampleBuffer.cpp',
    'source/SoundTouch/FIRFilter.cpp',
    'source/SoundTouch/InterpolateCubic.cpp',
    'source/SoundTouch/InterpolateLinear.cpp',
    'source/SoundTouch/InterpolateShannon.cpp',
    'source/SoundTouch/PeakFinder.cpp',
    'source/SoundTouch/RateTransposer.cpp',
    'source/SoundTouch/SoundTouch.cpp',
    'source/SoundTouch/TDStretch.cpp',
    'source/SoundTouch/BPMDetect.cpp',
    'source/SoundTouch/cpu_detect_x86.cpp',
)

soundtouch_inc = include_directories('include', 'source/SoundTouch')
soundtouch = static_library('soundtouch', soundtouch_sources,
    include_directories: soundtouch_inc,
    cpp_args: ['-DSOUNDTOUCH_INTEGER_SAMPLES=1'])
soundtouch_dep = declare_dependency(
    link_with: soundtouch,
    include_directories: soundtouch_inc,
    compile_args: ['-DSOUNDTOUCH_INTEGER_SAMPLES=1'])
