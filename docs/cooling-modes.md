# Cooling modes

This feature is experimental: the fan calibration, planning it and the suggested
modes may still change, and results can be off on some PCs. People are needed to
try it on other PCs, with and without AI; the
[readme](../README.md#help-wanted-try-it-with-and-without-ai) says how.

Cooling modes are fan settings measured for your PC instead of drawn by hand.
Fan calibration learns how well each fan group cools and how loud it is at several
loads. The app then offers modes on the **Fans** page:

| Mode | What it does |
|---|---|
| Quiet | As quiet as the PC can be without costing CPU power. It may run warmer |
| Balanced | The middle between Quiet and Performance |
| Gaming | For long, steady graphics load. Comes only from an AI's answer |
| Performance | Speeds fans up early, so the PC is cool before a heavy load has built up. Not really quiet |
| Full | Every calibrated group, and a calibrated pump, at 100% |

The app works out its own modes from fixed rules. For better ones, export the
measurements, give them to an AI, and import its answer.

If a microphone heard nothing from a fan group up to some speed, no mode runs
that group more than 5 points slower than that speed: 35% where nothing was
heard at 40%. Slower fans would cool less and be no quieter. Only to stay clear
of a hum may a mode go slower. Without a microphone, the slowest speed at which
the fans turn reliably is the only limit.

To choose a group's slowest speed yourself, set **Slowest speed** for it under
**Describe your PC**. Every mode then uses that instead, an AI's answer too, and
a later calibration keeps it. Fans that need more to turn still get it. A speed
at which the group hums is used as you set it, and a group that a mode leaves as
it is keeps the speed you gave it on the **Fans** page. Choose the mode again
afterwards: nothing changes for the fans before that.

Choosing a mode writes ordinary fan curves named after the mode and the group,
such as `Quiet: Rear Fans`, and points the calibrated groups at them. Curves from an
AI's answer end in `(AI)`. A curve you made yourself is never replaced or
removed, even one with such a name. The group
names come from **Describe your PC**. If the pump was calibrated, the mode can
also set the pump's own curve. You can inspect and edit these like any other
curve. Editing one, or changing a group's speed, simply means no mode is shown
as selected any more.

A fan group often cools more than the CPU: the power stages beside it, the
chipset, a drive. The calibration records those temperatures too and works out which
group each one depends on. A mode lets that group answer to them as well as
to the CPU, so it speeds up for whichever needs more. While those parts are
cool they ask for nothing. In the curve editor they are listed under **Also
follows**, where you can change or remove them, or add your own.

Each mode also brings a recommended response, which decides how calmly the
fans follow the temperature. The card shows it under the mode.

## The steps

1. **Run a calibration**, one part at a time. Versions before 1.4.1-Win.3 call
   each part a test.
2. **Describe your PC**: fan models, which way each group blows, where it
   sits, what is in the way of the air, and what you want from each mode.
   With several intake groups and several exhaust groups, do this before the
   Fans and CPU part: it then also compares the two sides.
3. **Export for an AI.** The app writes a folder. Nothing is sent anywhere.
4. Give the folder to an AI, or paste `INSTRUCTIONS.md` if it takes no files.
5. **Import an answer.** The app checks the answer and offers its modes.

Steps 2 to 5 are optional.

## Before you start a calibration

- **The daemon must be able to read the CPU temperature.** The calibration loads
  the CPU with fans slowed, so it refuses to start without it. On Windows
  that means the daemon running as the service or as administrator.
- **Keep the app running for the whole calibration.** You can minimize it. If the app
  closes, the daemon stops the calibration and restores your settings.
- **Close heavy programs, and leave the PC alone.** The calibration measures an idle
  baseline first. A program that keeps even one core busy in the background
  shifts the figures.
- **Room temperature** is optional, before and after each part. Nothing in the
  PC measures it.

The card shows the daemon's estimate for each part before you start. No part
may run for more than three hours.

## In a hurry: the quick calibration

**Quick** takes a little over ten minutes and runs by itself:

| Minutes | What happens |
|---|---|
| 1 | Rest with every fan at full speed, with nothing else running |
| 1 | All groups together at a medium, a slow and their slowest speed |
| 3 | A short listen: all fans, each group, and the pump. Left out without a microphone that hears the fans |
| 5 | The CPU at full load with every fan at full, medium and slow |
| 1 | Cooling down at full speed until the temperatures are back down |

The graphics card is not loaded.

- **With no full calibration yet**, it gives you a first set of modes. All groups
  change speed together, so it cannot tell which one cools what, and its
  modes treat them alike.
- **After a full calibration**, it is a check-up. It says whether the PC still cools
  as well or reached a limit it did not reach then, names a fan that no longer
  turns, raises a slowest speed at which a fan stops, and adds how loud each
  group is if the full calibration never listened. The full calibration's measurements stay.
  Ten minutes show a clear change, not a small one. If a slowest speed was
  raised, choose your mode again to use it.

A later Fans and CPU part replaces it.

## The parts of the calibration

The best order is Sound, Fans and CPU, Pump, and then Modes. Knowing the noise
of each speed first makes the modes better, and Modes tries the result.

**Fans and CPU** runs by itself. With three fan groups and no liquid
temperature it takes about two and a half hours.

1. Baseline: fans at full speed with the PC idle.
2. Minimum speed: each group is slowed to the lowest speed it accepts. If a
   fan stops there, the speed is raised until it starts again. No mode asks a
   group for less than that.
3. Sweep: each group steps through its speeds with no load, to record speed
   and loudness.
4. The CPU at full load with several combinations of fan speeds. Without a
   liquid temperature each group in turn runs fast while the others are slow.
   A CPU that holds itself at a temperature limit answers with power, and this
   way each group's share of it shows clearly.
   In a cool room the CPU may not get that hot. The limit an earlier calibration
   showed then still counts, unless the CPU has been hotter since.
5. Medium and light CPU load, which is what a PC spends its day at. Each ends
   with the speeds it began with, because the air going into a PC can change
   by a few degrees meanwhile and would otherwise pass for the fans' doing. The
   very slowest speed is only tried if no Sound calibration has said how fast the
   fans can turn unheard.
6. Intakes fast with exhausts slow, then the reverse, if there are at least two
   groups each way.
7. The load switched on and off, to record how the CPU's reading jumps.
8. The load gone, to see how fast the heat leaves.

If the estimate would run past the time limit, the app leaves out the intake
comparison first and says so.

**Pump** runs by itself. It appears when the PC has one pump that this app
controls and that reports its speed. It holds the fans at 60%, close to what
the modes use, and runs the pump at full, middle and minimum speed under full
load, at full and minimum speed under medium load, and at idle. It takes about 50 minutes.

**Sound** runs by itself with nothing loaded, and needs a microphone. It takes
about 25 minutes with three fan groups, or about an hour as the **Enhanced**
calibration described below. It needs no other part, but noise alone
makes no modes: run Fans and CPU or Quick as well, before or after.

1. It listens to the PC with everything at its slowest. That is the reference.
2. Then one thing after another speeds up slowly to full and slows down again
   while the app listens all the way: every fan, each group, the pump, the
   fans with the pump, each pair of groups, and each fan by itself. A whine or
   a resonance is found at whatever speed it sits.
3. It plays the speeds that Quiet, Balanced and Performance use at 55 and at
   75 °C and under full load, and tells how loud they are.
4. It sends each group from a slow speed to a fast one at once. Some fans get
   louder on the way than they are once there. If one does, the calibration tries
   slower and slower ramps, and Quiet and Balanced use the fastest quiet one.

- **A noise in the room** is heard on the way up or on the way down, but not on
  both, so most do no harm. If too much of a piece was disturbed, or the room
  changed, that piece is heard again, at most twice. All tries are then put
  together: at each speed the lowest level that was heard twice counts, since
  a noise from outside only ever adds. Pitches that only one try had are left
  out. A speed at which no two agree is marked as uncertain.
- **The app names what it is on**: the group, fan, pump or mode it listens to,
  and the speed of everything.
- **An AI can look for a bad fan** in the export: one that is out of balance,
  short of air or has a worn bearing often sounds unlike its neighbors.
- **You can stop it.** Finished pieces are kept, and the next Sound calibration within
  a day goes on from there if the microphone and its level are the same.
- **A fan that never reports its speed** while it runs alone is tried again, at
  most twice. If its reports still stay away it is shown as not heard, because
  nobody knows whether it turned.
- **Parts that amplify each other** are told: pairs of groups, or the fans with
  the pump, that are clearly louder together than their noises add up to. Such
  a pair of groups is also heard with one of them a little faster. If that
  helps, Quiet and Balanced keep them at slightly different speeds.
- **The graphics card's fans** can be listened to as well. This is off unless
  you tick it, and is offered for a PC with one NVIDIA card on Windows. The app
  sets the card's fans for about a minute, or about four in the enhanced calibration, never slower than the driver allows,
  and only while the card is under 60 °C and idle. It then gives them back and
  checks that the card took them. If it did not, the calibration ends, the app keeps
  trying with the fans at full speed, and it says so. If that message stays,
  restart the PC before you load the card. No mode ever controls the card's fans.

**Sound pictures.** Under **How loud each part is** the app draws what each
part sounded like on its way through its speeds: pitch across, speed upwards,
louder is stronger. A slanted line is a hum that follows the fan, an upright
line has nothing to do with its speed, and a single bright spot is a
resonance. Click a speed to see its spectrum as a curve, and drag the ends of
the pitch slider to look closer.

**Normal or Enhanced.** Normal is all the modes need. Enhanced then also holds
all fans, each group, the pump, the card's fans if you ticked them, and each
fan by itself at steady speeds and listens to each for 20 seconds. Nothing
changes speed meanwhile, so pitches are sharp instead of smeared. Where a group
got much louder from one speed to the next, or a speed was uncertain, those
speeds are held too, and what they give replaces the uncertain figure. If a Normal
calibration finished within the last week, with the same fans and microphone, only
this part is added to it.

- **Close look** shows those speeds. **Filter out the hiss** takes away what
  the microphone also heard with the PC at its slowest. Dashed lines mark the
  pitch of the fan blades and its multiples, so a pitch from something else
  stands out.
- **Fine** and **Finest** work the curve out again from the recording, for the
  pitches in view. The finest tells pitches about 0.7 Hz apart, which is
  two nine-blade fans that turn 5 rpm apart.
- Single fans are compared at a speed they were held at. Without that, they are
  compared only if all of them got to the same speed.
- The recordings are kept on this PC, in the app's own data folder, so anything
  said in the room meanwhile is on them. Those of the last three calibrations stay.
  **Open the recordings** shows them.

It stops at once if the microphone hears no difference between slow and fast
fans, and it puts fans at full speed if anything gets warm. Its results replace
the loudness and fan speeds from Fans and CPU, so that part need not be run
again. If the hardware does not let one fan of a group run alone, the group is
measured as a whole.

**Modes** runs by itself and tries the modes on offer, including those from an
imported answer. It takes about 50 minutes with three modes. Each mode is
followed the way the daemon would follow it, for several minutes with the CPU at
full load and again at medium load. Before and after, every fan and the pump run
at full speed for comparison. **Findings** then shows the speeds each mode
settled at, the CPU temperature, how much CPU power it gave up, and with a
microphone how loud it was, beside what the app had worked out. A mode that lets
something get too hot is stopped at once with the fans at full speed, and it is
marked. Once the modes change, their old trial no longer counts.

**Game** needs you at the PC. The app asks you to start a game or a looping
benchmark. It measures several fan speeds, then the game with part of the CPU
loaded as well, then fifteen minutes of the game running on.

A part can be run again by itself. Running Fans and CPU with different fans
drops the other parts, because they no longer describe the PC. An imported
answer is checked again against the new measurements.

Nothing is saved to your fan settings during a calibration. They change only when you
choose a mode afterwards.

## Calibrating while you are away

Under **Run a calibration**, **Calibrate while I'm away** plans Sound, Fans and CPU,
Pump, Modes and Quick, in that order whatever order you pick them in. The Game part
needs someone to start the game, so it is not offered. Planning works on Windows
only for now: elsewhere the app cannot tell whether someone is using the PC.

- They start as soon as you are away, or at a time you set. In both cases each
  calibration waits until nobody has used the mouse or keyboard for five minutes and
  the CPU has been quiet for one. After twelve hours without that the app gives
  up.
- Between two calibrations the PC gets two minutes to cool down. A calibration that fails does
  not stop the ones after it. Cancelling one does.
- The app has to be running. It may be minimized or in the tray. If it is
  closed or the PC restarts, the plan is kept and goes on once the app is open
  again. A time that passed less than twelve hours ago is caught up on; an older
  one is shown as missed.
- A calibration that was cut off is started once more. Sound goes on where it stopped,
  the others begin anew. If it is cut off again, it is left alone.
- The PC does not go to sleep by itself while calibrations are planned or running.
- The card shows how each calibration went when you are back, and **Findings** lists
  what each one found, with its date.

## Deleting results

**Findings** has a **Delete** button at each calibration and one for all of them. The
modes are worked out again from what is left, and there are none without Fans
and CPU or Quick. **Bring back deleted calibrations** undoes it, until the same calibration has
been run again or the fans have changed. Deleting the Sound calibration deletes the
recordings for good, and deleting everything also removes an imported answer. The fans keep the settings they have at that moment.

## Listening with a microphone

On Windows the app can listen. It measures how loud the PC is and finds tones
that stand out, such as a hum or a whine. The **Sound** part is made for this,
and Quick takes a short listen. Modes listens to each mode as it runs. Fans and
CPU, Pump and Game do not listen: noise measured
one part at a time in a quiet room says more, and the app and the AI export
add it up for every fan speed that was held in the other parts.

- Pick the microphone on the card and press **Set up**. The screen checks
  Windows' permission, mute and level, tells you whether the sound comes
  unfiltered, shows what it hears, and has a two-minute **Fan check** that says
  whether this microphone can hear your fans at all. If you plug one in while
  the app is open, press **Refresh** to see it in the list.
- Choose the real microphone, not a program such as a headset's sound mixer.
  Those remove steady noise, which is what a fan makes.
- Once you start calibrating, leave the level and any microphone boost alone.
- Keep it about half a meter from the case, not resting on it, and in the same
  place for every part. Keep the room quiet.
- Only loudness and tone figures are kept, except in the enhanced Sound calibration,
  which also saves what it recorded. No audio is sent anywhere or exported.
- If the room is too noisy, the app says so. Measurements it is not sure of are
  marked, and loudness it could not measure is estimated from fan speed.

Levels are in dBFS, weighted as an ear hears: decibels under the loudest the
microphone can record, so louder is closer to 0. How much louder something is
is the same in dBFS and in dBA. For figures in dBA, hold a sound meter or a
phone with a sound meter app beside the microphone while the fan check runs
all fans at full speed, and enter its reading under **Show dBA too**. It holds
as long as the microphone stays where it is, at the same level.

## What the export contains

| File | Contents |
|---|---|
| `INSTRUCTIONS.md` | What to do, your description, the measurements, the rules and the answer format. Enough by itself |
| `summary.json` | The same measurements as data |
| `run_fans_cpu.csv`, `run_pump.csv`, `run_sound.csv`, `run_game.csv`, `run_modes.csv` | One row for each second of each part you ran |
| `answer_app.json` | The app's own modes, in the answer format |
| `pc.md` | Your description |

Device addresses, serial numbers and drive models are left out. What you type
into the description is included, so leave out anything private.

## What the import checks

An answer is never trusted. Whatever it says:

- Every curve reaches 100% by the temperature at which the app's own curves
  do.
- No group runs below the slowest speed at which its fans turned reliably, nor
  below the slowest speed you set for it. Where you set none, the limit for fans
  a microphone did not hear counts, as in the app's own modes.
- A curve that follows the CPU runs its fans at 40% or more from 70 °C and at
  60% or more from 80 °C. One that follows the graphics card runs at 50% from
  75 °C and 100% from 83 °C.
- From 60 °C up, no curve is slower than the slowest speed the calibration held at
  that temperature.
- The fans the CPU depends on, and the pump, follow the CPU or its liquid.
  Those are the fans you said sit on the CPU cooler's radiator, or else the
  ones that cooled it most in the calibration.
- No response setting is slow enough to leave fans slow for more than about 90
  seconds after a load starts.
- A mode that breaks the first of those two rules, leaves out a group, or
  slows fans down as it gets hotter is refused. The others still count.

The import screen lists everything it changed or refused. Nothing changes on
your PC until you choose a mode. **Use the app's own modes** drops the import.

## Safety

- A step ends early and fans go to full speed if the CPU reaches 90 °C, the
  graphics card 83 °C or the liquid 48 °C.
- The whole calibration stops at 94 °C, 86 °C or 52 °C, if a fan group disappears,
  if the app stops responding, or if the PC goes to sleep. Outside the
  full-speed baseline it also stops if a temperature goes five seconds
  without reporting.
- Whenever a calibration with CPU or graphics load stops, fans run at full speed until
  the PC is about as cool as before the calibration: within 5 °C of where it began, and
  never above 60 °C for the CPU, 55 °C for the graphics card or 40 °C for the
  liquid. That often takes seconds. After three minutes your saved settings
  return in any case. A Sound calibration loads nothing, so a cancelled one gives your
  settings back at once.
- If the daemon itself is stopped during a calibration, the last thing it tells the
  fans and the pump is to run at full speed.
- **A pump this app controls** is held at full speed during the Fans and CPU
  and Game parts, so that its own changes are not mistaken for an effect of
  the fans. While the app listens to the fans with nothing loaded, the pump
  runs at its slowest. It never stops, and it goes to full speed whenever a
  calibration is cut short. A pump on motherboard sync or **Device** mode is left
  alone, and so are fans plugged into the liquid cooler's own header.
- Under load, fans never go below the slowest speed at which every fan in the
  group was seen spinning.
- A group left on **Device** mode, or with no saved setting, is put back at
  about the speed it was found at.
- A wired group on motherboard sync is not tuned and stays with the
  motherboard.
- **Do not stop the daemon during a calibration.** The app stops the CPU load at
  once, but the fans keep their last calibration speed until their own firmware
  takes over a few minutes later.

While a cooling mode is in use, the daemon also watches the motherboard's
power stages, the chipset and the drives, where it can read them. A CPU curve
cannot see those. If one gets hot, every calibrated group speeds up until it has
cooled by 5 °C.

## Reading the results

The table under the mode buttons shows what to expect from the app's own
modes: loudness as decibels above the quietest your PC can be, and the
temperatures the model predicts for idle, light work, heavy CPU work and
gaming. An imported mode shows the AI's explanation instead.

**Findings** list what the measurements showed, for example a fan that spins
much slower than its neighbours, a group that makes no measurable difference,
or a speed above which more noise buys almost no cooling. They also say when
another program was probably busy during a calibration: the same CPU load then
draws a different power, and the figures are less reliable.

The predictions assume the room temperature of the day you ran the calibration. In a
warmer room every mode runs a little faster.

## How a curve responds

A CPU's temperature reading jumps by many degrees within a second when its
load changes, long before the cooler has more heat to move. A curve that
follows the reading directly sends the fans up and down with every jump.

Each curve on the Fans page, and a pump's own curve, has a **Response**
setting:

- **As before** follows the reading directly.
- **Fast**, **Balanced** and **Smooth** follow a slow average of the
  reading, speed up gradually, and slow down only after the temperature has
  stayed lower for a while. Smooth waits longest.

Whatever the setting, a reading that stays hot for three seconds is acted on
at once, and a channel that loses its reading runs at full speed as before.

A cooling mode writes its curves with a response of its own: Quiet starts
from Smooth, Balanced from the setting of that name, Performance from Fast. Where the calibration
recorded the load switching on and off, each mode's response is then chosen by
replaying that recording: the calmest one that still brings the fans up in
time under a steady load. The line under the results table says how often the
fans that follow the CPU changed direction with that response, and how often
they would have with none.

## Going back to your own settings

Pick any speed or curve for a group on the Fans page, and for the pump on its
own page, as before. A mode's curves can be deleted once no group uses them.
Run the calibration again after changing fans, the case, or the cooler.

## Limits of this version

- The Game part needs an NVIDIA card, because the calibration has to see the card's
  load to know a game is running.
- A curve follows one sensor. If an answer gives a group more than one, the
  app keeps the one that cools most when hot and says which it left out.
- Motherboard fan headers are not tuned.
- Modes are switched from the Fans page only.
