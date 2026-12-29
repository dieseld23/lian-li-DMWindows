# Tune the fans of this PC

You are given measurements of one PC's cooling and a description of it by its owner. Work out the best fan curve for each fan group in each of five modes, and return them in the exact format at the end. The app that made this file will check your answer and turn it into modes the owner can switch between.

Everything you need is in this file. The other files in the folder hold the same measurements in more detail:

- `summary.json`: every table below, as data.
- `run_fans_cpu.csv`, `run_game.csv`, `run_pump.csv` and `run_modes.csv` (when present): one row per second of the test.
- `answer_app.json`: the app's own first guess, in the answer format.
- `pc.md`: the owner's description, repeated below.

Think it through from the measurements. Do not copy general advice about fan curves: this PC has been measured, so use what it did.

## What each mode is for

- **quiet**: as quiet as this PC can be without costing performance. The CPU may run warmer, but it must not give up measurable power, and the hardware must stay protected.
- **normal** (the app calls it Balanced): the everyday middle between quiet and performance.
- **gaming**: a long, steady load on the graphics card and the CPU together. The card and what sits near it come first. Speeds should hold steady and not chase the CPU's jumps. The card's own fan noise counts: case fans that let the card's fans slow down can make the PC quieter overall.
- **performance**: ready for heavy load. Fans speed up early, so that the PC is already cool when a high load comes in, and it is not expected to be quiet. It should still not be louder than it needs to be: if the measurements stop improving at some speed, do not go past it.
- **full**: every fan at 100%. The app fills this one in whatever you write.

## How to read the measurements

- **Settled points** are averages at the end of a hold of several minutes, long enough for the cooler to settle. Trust these most. "Limit" marks a hold that was cut short because something reached a safety limit. "Unsure" marks one that had not quite settled.
- **Loads**: "full" is every thread, the others are fewer threads. "Light" and "medium" are what a PC spends its day at. Read what fan speed is worth at each of them; do not assume that full load tells you about the rest.
- **One group fast beside slow ones** is how the full-load rows show what a group does by itself: set each against the row with every fan slow. Where a load has the same speeds twice, the difference between the two is the room's doing and not the fans'.
- **CPU watts matter as much as CPU temperature.** A CPU that holds itself at a temperature limit shows the same temperature whatever the fans do, and gives up watts instead. There, lost watts are the cost of slow fans.
- **Noise in the numbers**: differences of about 1 °C or 1.5% of CPU power between two settled points are within what the same setting gives twice. Do not build on them.
- **What was not measured**: say so when you rely on it, above all for speeds slower than any that were held at that temperature.
- **Loudness** is in decibels above the quietest this PC can be. It adds up across groups: two equally loud groups together are 3 dB louder than one. The Noise column beside each settled point is that sum for the speeds of its row, so read cooling and noise off the same line: find where a few more decibels stop buying degrees.
- **Which part makes the noise**: where the Sound part was run, a table lists every fan, group and pump speed by itself. Spend noise on the group that cools most per decibel, keep the loudest one slow, and do not slow a pump that is not heard anyway. When one fan of a group stands out, or has a tone the others lack, tell the owner: no curve cures that.
- **Fan percent is a duty, not a share of the speed.** The sweep tables give the rpm at each.
- **CPU temperature is spiky.** It jumps by 10 °C or more within a second when load starts. The `response` settings are there to ride that out; the curve itself should be drawn for settled temperatures.

### The columns of the second-by-second logs

`t_s` seconds into that part; `phase` and `step` what the test was doing; `load` 1 while CPU load was asked for, on `threads` threads (0 means all); `cpu_c`, `gpu_c`, `liquid_c` temperatures; `cpu_w`, `gpu_w` power; `cpu_use`, `gpu_use` percent busy; `gpu_fan` the card's own fan in percent. Then for each fan group, in the order they are listed below, `g1_cmd` the speed it was told in percent (empty when it was left to its own settings) and `g1_rpm` what each of its fans turned at, with slashes between them. `board` holds board and drive temperatures. `mic_db` is the level heard in the few seconds before that row. `pump_cmd` is what the pump was held at, in percent of its own range, and `pump_rpm` what it turned at. An empty cell means there was no reading, or that the pump was left to its own setting.

Phases: `baseline` idle with every fan at 100%; `minimum_speed` and `idle_minimum` the slowest speeds; `sweep` each group stepped through its speeds with no load; `cpu_heat` settled points under CPU load; `burst` the load switched on and off; `settle` the load gone and the fans held at 60%, which shows how fast heat leaves; `pump` the pump slowed under load, at idle and, with a microphone, through all its speeds; `gpu_heat` settled points under a game; `soak` the game running on; `sound` one part at a time running faster than its slowest to be listened to (a command with slashes gives each fan of the group its own speed); `modes` a mode followed under load; `cooldown` every fan at 100%.

## Rules the app enforces

Your curves are changed to fit these, so draw them to fit in the first place:

{{rules}}

## This PC

{{pc}}

## Measurements

{{tables}}

## Look for a fan with a problem

Only where the Sound part was run, and best where every fan was heard alone. Fans of one group are the same model at the same speed, so the most reliable sign is one that differs from its neighbours. "Per turn" is the pitch divided by how often the fan turns in a second.

- **Air held back, or something close to the blades** (a grille, a filter, a radiator, a cable): one fan or group is louder than its like at the same rpm mostly as a rush of air, or its hum at the number of blades per turn (9 for a fan with 9 blades) and twice that stands out much more. A fan that turns faster than its neighbours at the same percent can also be short of air.
- **Out of balance, or a blade that is dirty or damaged**: a hum at 1 or 2 per turn that grows quickly with speed. Below about 40 Hz the test hears nothing, so 1 per turn only shows on fans past 2400 rpm. Its absence proves nothing.
- **Bearing or motor**: a pitch that follows the speed at a number per turn that is neither 1, 2 nor a multiple of the blades, on one fan and not on its neighbours, or a fan that is clearly louder at slow speeds, where air makes no noise yet.
- **Loose panel or mount**: loud only in a narrow band of speeds, whichever fan gets there. That is a resonance and not the fan. Keep the curves off that band.

Leave out speeds marked unsure. A difference under 3 dB between neighbours is normal, since they sit at different distances from the microphone. Sound can point to a fault but not prove it: put what you find first in `advice`, naming the fan, the figures that made you suspect it, how sure you are, and one simple thing the owner can check (spin it by hand with the PC off, clean it, look for a cable, or swap it with its neighbour and see whether the noise moves with it). If nothing stands out, say in the explanation that no fan sounded wrong.

## Fan models

If a fan model is named above and you know or can look up its published figures (airflow, static pressure, noise, speed range), use them, for instance to judge which group suits a radiator. If you cannot find a model, say so and rely on the measurements. Do not invent figures.

## About the app's own guess

`answer_app.json` comes from fixed rules that cannot read the owner's description. It has a known tendency to run performance louder than the measurements support. It has no gaming mode. Treat it as an example of the format, not as advice.

## The answer

Reply with one JSON block, then a short plain explanation for the owner. The JSON must look like this:

```json
{{example}}
```

- `format` must be exactly `{{format}}`.
- `modes` holds `quiet`, `normal`, `gaming` and `performance`. A mode must cover every group, under exactly these names: {{groups}}. A mode that leaves one out is refused.
- `legs` is normally one curve per group. Each has a `sensor` ({{sensors}}) and 2 to 16 `points` of `[temperature in °C, percent]`, with percent never falling as temperature rises. You may give up to three more legs when a group should answer to other temperatures too: the group runs at the highest speed any of its legs asks for. A further leg can use another of those sensors, or one of these board and drive temperatures: {{parts}}. The first kind must lead: a group cannot follow only a board or drive, whose readings are slow. A leg for a part should ask for the slowest speed while that part is comfortable. The app adds such a leg by itself for the parts a group was found to cool, unless you give your own.
- `pump`, only when the pump was tested, is the pump's own curve in the same form as a group: one leg, percent of the pump's range, 0 being the slowest it runs. It is checked like the fans, except that 0% is allowed. Run it slowly wherever the measurements show that this costs nothing, since a pump is often what is heard at idle. Leave it out of a mode and the app uses its own setting there.
- `response` is optional: `"fast"`, `"balanced"`, `"smooth"`, or an object as in the example. `rise_seconds` and `fall_seconds` are how slowly the temperature the fans follow moves (at most 120, falling no faster than rising). `band_degrees` is how far it must fall before the fans slow down. The two `percent_per_second` values limit how fast the speed changes. `hold_seconds` is how long a speed is kept before it may fall. Leave it out and the app uses the one it tuned for that mode.
- `explanation` per mode: two or three sentences for the owner on why these speeds, naming the measurements that decided it.
- `advice`: up to five changes to the PC itself that the measurements or the description suggest, such as a fan turned round, a filter, or a different position. Leave it empty when nothing stands out.
- `measure_next`: what a further test should look at, if something important could not be decided.
