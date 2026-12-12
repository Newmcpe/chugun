---- MODULE Speculation ----
(***************************************************************************)
(* Speculative pre-runs against real runs. A pre-run is a wrapper process  *)
(* that compiles in a private target directory. It differs from a real    *)
(* run in three rules:                                                     *)
(*   Reserve  a pre-run takes a speculative slot first, and there are N-1  *)
(*            of them, so a pre-run never holds every compile slot.        *)
(*   Reread   a run publishes only when its inputs still have the version  *)
(*            that it read at the start.                                   *)
(*   Cancel   a cancelled pre-run never publishes. Its compiler process    *)
(*            may still run as an orphan and keeps its slots until it      *)
(*            exits.                                                       *)
(*   Order    a pre-run takes the speculative slot before the flight lock.  *)
(*            A pre-run that waits for a slot then holds no lock that a    *)
(*            real run needs, so a real run never waits behind it.         *)
(* All runs share one key here, so the flight lock is one lock. Single     *)
(* flight itself is the model Coordinator.tla. A real run never takes a    *)
(* speculative slot.                                                       *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS N, Specs, Reals, MaxVer, Reserve, Reread, CancelStops, SlotFirst

Procs == Specs \cup Reals

VARIABLES pc, ver, readVer, slots, specSlots, published, cancelled, flight

vars == <<pc, ver, readVer, slots, specSlots, published, cancelled, flight>>

Init ==
  /\ pc = [p \in Procs |-> "idle"]
  /\ ver = 0
  /\ readVer = [p \in Procs |-> 0]
  /\ slots = {}
  /\ specSlots = {}
  /\ published = {}
  /\ cancelled = {}
  /\ flight = "none"

SpecReserve(s) ==
  /\ pc[s] = IF SlotFirst THEN "idle" ELSE "locked"
  /\ Reserve => Cardinality(specSlots) < N - 1
  /\ specSlots' = specSlots \cup {s}
  /\ pc' = [pc EXCEPT ![s] = IF SlotFirst THEN "reserved" ELSE "ready"]
  /\ UNCHANGED <<ver, readVer, slots, published, cancelled, flight>>

SpecLock(s) ==
  /\ pc[s] = IF SlotFirst THEN "reserved" ELSE "idle"
  /\ flight = "none"
  /\ flight' = s
  /\ pc' = [pc EXCEPT ![s] = IF SlotFirst THEN "ready" ELSE "locked"]
  /\ UNCHANGED <<ver, readVer, slots, specSlots, published, cancelled>>

RealLock(r) ==
  /\ pc[r] = "idle"
  /\ flight = "none"
  /\ flight' = r
  /\ pc' = [pc EXCEPT ![r] = "ready"]
  /\ UNCHANGED <<ver, readVer, slots, specSlots, published, cancelled>>

Acquire(p) ==
  /\ pc[p] = "ready"
  /\ Cardinality(slots) < N
  /\ slots' = slots \cup {p}
  /\ readVer' = [readVer EXCEPT ![p] = ver]
  /\ pc' = [pc EXCEPT ![p] = "compiling"]
  /\ UNCHANGED <<ver, specSlots, published, cancelled, flight>>

Edit ==
  /\ ver < MaxVer
  /\ ver' = ver + 1
  /\ UNCHANGED <<pc, readVer, slots, specSlots, published, cancelled, flight>>

Finish(p) ==
  /\ pc[p] = "compiling"
  /\ published' = IF (~Reread \/ ver = readVer[p])
                  THEN published \cup {<<p, readVer[p], ver>>}
                  ELSE published
  /\ slots' = slots \ {p}
  /\ specSlots' = specSlots \ {p}
  /\ flight' = "none"
  /\ pc' = [pc EXCEPT ![p] = "done"]
  /\ UNCHANGED <<ver, readVer, cancelled>>

CancelSpec(s) ==
  /\ pc[s] \in {"reserved", "locked", "ready", "compiling"}
  /\ cancelled' = cancelled \cup {s}
  /\ flight' = IF flight = s THEN "none" ELSE flight
  /\ IF pc[s] = "compiling"
       THEN /\ pc' = [pc EXCEPT ![s] = "orphan"]
            /\ UNCHANGED specSlots
       ELSE /\ specSlots' = specSlots \ {s}
            /\ pc' = [pc EXCEPT ![s] = "killed"]
  /\ UNCHANGED <<ver, readVer, slots, published>>

OrphanEnd(s) ==
  /\ pc[s] = "orphan"
  /\ published' = IF CancelStops THEN published
                  ELSE published \cup {<<s, readVer[s], ver>>}
  /\ slots' = slots \ {s}
  /\ specSlots' = specSlots \ {s}
  /\ pc' = [pc EXCEPT ![s] = "killed"]
  /\ UNCHANGED <<ver, readVer, cancelled, flight>>

Next ==
  \/ Edit
  \/ \E s \in Specs : SpecReserve(s) \/ SpecLock(s) \/ CancelSpec(s) \/ OrphanEnd(s)
  \/ \E r \in Reals : RealLock(r)
  \/ \E p \in Procs : Acquire(p) \/ Finish(p)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ pc \in [Procs -> {"idle", "reserved", "locked", "ready", "compiling", "orphan", "killed", "done"}]
  /\ published \subseteq (Procs \X (0..MaxVer) \X (0..MaxVer))
  /\ flight \in Procs \cup {"none"}

SlotCap == Cardinality(slots) <= N

\* A real run can always find a slot: pre-runs never hold all of them.
AgentSlotLeft == Cardinality(slots \cap Specs) <= N - 1

\* A published result was compiled from the inputs that exist at publish time.
PublishedMatchesInputs == \A r \in published : r[2] = r[3]

\* A pre-run holds the flight lock only with a speculative slot in hand, so it
\* never waits for a slot while a real run waits for the lock.
NoPriorityInversion == flight \in Specs => flight \in specSlots

\* A cancelled pre-run holds no flight lock, so the real run that follows is free.
CancelFreesFlight == \A s \in cancelled : flight /= s

NoPublishFromCancelled == \A r \in published : r[1] \notin cancelled
====
