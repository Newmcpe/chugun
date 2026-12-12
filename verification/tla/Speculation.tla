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
(* Single flight on one key is the model Coordinator.tla.                  *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS N, Specs, Reals, MaxVer, Reserve, Reread, CancelStops

Procs == Specs \cup Reals

VARIABLES pc, ver, readVer, slots, specSlots, published, cancelled

vars == <<pc, ver, readVer, slots, specSlots, published, cancelled>>

Init ==
  /\ pc = [p \in Procs |-> "idle"]
  /\ ver = 0
  /\ readVer = [p \in Procs |-> 0]
  /\ slots = {}
  /\ specSlots = {}
  /\ published = {}
  /\ cancelled = {}

SpecAcquire(s) ==
  /\ pc[s] = "idle"
  /\ Reserve => Cardinality(specSlots) < N - 1
  /\ specSlots' = specSlots \cup {s}
  /\ pc' = [pc EXCEPT ![s] = "reserved"]
  /\ UNCHANGED <<ver, readVer, slots, published, cancelled>>

Acquire(p) ==
  /\ pc[p] = IF p \in Specs THEN "reserved" ELSE "idle"
  /\ Cardinality(slots) < N
  /\ slots' = slots \cup {p}
  /\ readVer' = [readVer EXCEPT ![p] = ver]
  /\ pc' = [pc EXCEPT ![p] = "compiling"]
  /\ UNCHANGED <<ver, specSlots, published, cancelled>>

Edit ==
  /\ ver < MaxVer
  /\ ver' = ver + 1
  /\ UNCHANGED <<pc, readVer, slots, specSlots, published, cancelled>>

Finish(p) ==
  /\ pc[p] = "compiling"
  /\ published' = IF (~Reread \/ ver = readVer[p])
                  THEN published \cup {<<p, readVer[p], ver>>}
                  ELSE published
  /\ slots' = slots \ {p}
  /\ specSlots' = specSlots \ {p}
  /\ pc' = [pc EXCEPT ![p] = "done"]
  /\ UNCHANGED <<ver, readVer, cancelled>>

CancelSpec(s) ==
  /\ pc[s] \in {"reserved", "compiling"}
  /\ cancelled' = cancelled \cup {s}
  /\ IF pc[s] = "reserved"
       THEN /\ specSlots' = specSlots \ {s}
            /\ pc' = [pc EXCEPT ![s] = "killed"]
       ELSE /\ pc' = [pc EXCEPT ![s] = "orphan"]
            /\ UNCHANGED specSlots
  /\ UNCHANGED <<ver, readVer, slots, published>>

OrphanEnd(s) ==
  /\ pc[s] = "orphan"
  /\ published' = IF CancelStops THEN published
                  ELSE published \cup {<<s, readVer[s], ver>>}
  /\ slots' = slots \ {s}
  /\ specSlots' = specSlots \ {s}
  /\ pc' = [pc EXCEPT ![s] = "killed"]
  /\ UNCHANGED <<ver, readVer, cancelled>>

Next ==
  \/ Edit
  \/ \E s \in Specs : SpecAcquire(s) \/ CancelSpec(s) \/ OrphanEnd(s)
  \/ \E p \in Procs : Acquire(p) \/ Finish(p)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ pc \in [Procs -> {"idle", "reserved", "compiling", "orphan", "killed", "done"}]
  /\ published \subseteq (Procs \X (0..MaxVer) \X (0..MaxVer))

SlotCap == Cardinality(slots) <= N

\* A real run can always find a slot: pre-runs never hold all of them.
AgentSlotLeft == Cardinality(slots \cap Specs) <= N - 1

\* A published result was compiled from the inputs that exist at publish time.
PublishedMatchesInputs == \A r \in published : r[2] = r[3]

NoPublishFromCancelled == \A r \in published : r[1] \notin cancelled
====
