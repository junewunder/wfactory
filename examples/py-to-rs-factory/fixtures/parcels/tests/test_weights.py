from parcels.weights import whole_kilos


def test_a_part_of_a_kilo_counts_as_one():
    assert whole_kilos(1001) == 2
