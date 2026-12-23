# Read the answers

## twin_find

```text
12 found, first 2 shown; narrow the search or raise limit
part/4711  "Line 0 machine 3 motor 1"  motor n=12  in line/0/machine/3  at 31.2 8.4 0.9  2.1 m away  line/motor/12/temp = 83.1  marked
```

- `motor n=12`: the 12th motor counting from 0. Signal paths and panel titles use this number, not the number in the name.
- `at`: the center of the box, where the part is now. A group's box is measured with its parts at rest.
- `2.1 m away`: the gap between the two boxes, not between centers. 0 means that they touch.
- The signal shown is the one that passed the test.
- A key, path or family in quotes contains spaces or special characters. Pass it on without the quotes and with its escapes read as JSON.

An answer with 0 found says which condition ruled everything out. Change that one:

| The answer says | Do |
| --- | --- |
| no node matches the words | Use fewer words, or the names in the overview |
| none is marked now | Nothing is highlighted; test a signal instead |
| none is driven by a signal | Take the path from the overview's signal list |
| none is inside the limits | The values' range is given; the honest answer may be "none" |
| none is within the distance | Raise `within_m`, or leave it out and take the nearest |

## twin_read

```text
part/4711  "Line 0 machine 3 motor 1"  motor n=12  in line/0/machine/3  at 31.2 8.4 0.9
  from line/0/robot/0: 2.1 m gap, offset 3 -1.2 0.4 m, heading 338.2 deg
  shown with color #A2142FD8, outline #EDB120FF
  line/motor/12/temp = 83.1; over 60 s: first 71, min 70.8, max 83.1, mean 77  [binding:motor-temp]
```

- `first` is the oldest value in the window. Compare it with the value now to see the direction.
- The window can be shorter than you asked for when the runtime has not run that long; `over` gives its real length.
- "s old" appears once a value has not changed for 5 seconds. A sensor that should be live may have stopped.
- `[binding:...]` and `[motion:...]` say what the twin does with the signal.

## Questions that need several steps

"Which motor near robot 0 of line 0 is over 80 degrees, and since when?"

1. `twin_find {"text": "line 0 robot 0", "kind": "group", "limit": 3}` gives `line/0/robot/0`.
2. `twin_find {"near": "line/0/robot/0", "family": "motor", "signal": {"path": "temp", "above": 80}, "limit": 5}` gives the nearest first.
3. `twin_read {"keys": ["part/4711"], "relative_to": "line/0/robot/0", "window_s": 300}` gives the trend. History goes back 5 minutes at most, so "longer than 5 minutes" can be the right answer.
